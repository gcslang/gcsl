//! GCSL 2's values and evaluator.
//!
//! The runtime knows nothing of syntax or types. It runs [`ir::Program`]s,
//! which the checker produces with every operation resolved, and computes
//! [`Value`]s. Everything here can be shared between threads.
//!
//! Numbers follow Python's semantics, with one difference: a [`Float`] is
//! always finite. See [`Int`] and [`Float`].

mod builtin;
mod error;
mod eval;
mod float;
mod graph;
mod host;
mod identity;
mod int;
pub mod ir;
mod key;
mod lazy;
mod operation;
mod profile;
mod purity;
mod range;
mod report;
mod rest;
mod run;
pub mod types;
mod value;
mod value_identity;

pub use builtin::{Builtin, BuiltinType};
pub use error::{ArgumentNotTaken, ArithError, ErrorKind, EvalError, Sequence, TraceStep};
pub use eval::{MAX_CALL_DEPTH, evaluate};
pub use float::Float;
pub use graph::{Graph, RetainedValue};
pub use host::{ExternValue, HostData, Identity, PropertyData};
pub use identity::CodeIdentities;
pub use int::{Int, MAX_INT_BITS};
pub use key::{Key, KeyFilter, written_name};
#[cfg(feature = "count-cells")]
pub use lazy::count;
pub use operation::{
    CallId, Fulfil, Issue, LazyValue, LineId, Need, Order, Pending, RawAnswer, RawCall, RawDemand,
};
pub use profile::{EvaluationEvent, EvaluationProfile, EvaluationSite};
pub use range::SteppedRange;
pub use run::{Run, RunStop, definition_properties};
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
        assert_send_sync::<Graph>();
        assert_send_sync::<Pending>();
        assert_send_sync::<RawDemand>();
        assert_send::<Fulfil>();
        // A run is stepped by one thread at a time, and can move between
        // them between steps.
        assert_send::<Run>();
    }

    fn assert_send<T: Send>() {}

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
        let error = evaluate(builder.finish(div)).unwrap_err();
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
        let value = evaluate(builder.finish(compare)).unwrap();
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
        let value = evaluate(builder.finish(root)).unwrap();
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
        let value = evaluate(program).unwrap();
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
        assert_eq!(evaluate(program).unwrap().to_string(), "15");
    }

    #[test]
    fn a_fragment_built_apart_with_several_slots_read_is_linked_once() {
        // `c`, built apart, has two slots that others read: 5, and 5 + 1,
        // which reads the first. `b`, built apart, reads both, numbered
        // the other way round, and multiplies them. The program reads `b`
        // and the first slot of `c`: `c` is one fragment of it, whose two
        // slots are each a global, so its root body runs once.
        let mut c = ProgramBuilder::new();
        let five = int(&mut c, 5);
        let first = c.slot(five);
        let read = c.add(NodeKind::Load(SlotRef { up: 0, slot: first }), span(0));
        let one = int(&mut c, 1);
        let six = c.add(
            NodeKind::Arith(ArithOp::Add, NumKind::Int, read, one),
            span(0),
        );
        let second = c.slot(six);
        let c = c.finish_apart(six).expect("one fragment, built apart");
        let mut b = ProgramBuilder::new();
        let (then, now) = (b.external_global(), b.external_global());
        let x = b.add(NodeKind::Global(then), span(0));
        let y = b.add(NodeKind::Global(now), span(0));
        let product = b.add(NodeKind::Arith(ArithOp::Mul, NumKind::Int, x, y), span(0));
        let slot = b.slot(product);
        let b = b.finish_apart(product).expect("one fragment, built apart");
        let mut builder = ProgramBuilder::new();
        let (global_b, global_six, global_five) = (
            builder.external_global(),
            builder.external_global(),
            builder.external_global(),
        );
        let x = builder.add(NodeKind::Global(global_b), span(0));
        let y = builder.add(NodeKind::Global(global_five), span(0));
        let root = builder.add(NodeKind::Arith(ArithOp::Add, NumKind::Int, x, y), span(0));
        let program = builder.finish_linked(
            root,
            vec![
                crate::ir::Linked {
                    fragment: b.fragment().clone(),
                    slot,
                    links: [global_six, global_five].into(),
                },
                crate::ir::Linked {
                    fragment: c.fragment().clone(),
                    slot: second,
                    links: [].into(),
                },
                crate::ir::Linked {
                    fragment: c.fragment().clone(),
                    slot: first,
                    links: [].into(),
                },
            ],
        );
        assert_eq!(program.fragment_count(), 3);
        let shared = program.global(global_six).fragment;
        assert_eq!(program.global(global_five).fragment, shared);
        assert_eq!(program.fragment_globals(shared).len(), 2);
        assert_eq!(evaluate(program).unwrap().to_string(), "35");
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
        assert_eq!(evaluate(program).unwrap().to_string(), "7");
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
        let value = evaluate(builder.finish(sum)).unwrap();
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
        assert!(matches!(evaluate(builder.finish(two)), Ok(Value::Int(_))));
    }

    #[test]
    fn a_chain_of_forced_root_slots_still_releases_its_recipes() {
        let mut builder = ProgramBuilder::new();
        let one = int(&mut builder, 1);
        let mut slot = builder.slot(one);
        for _ in 0..crate::value_identity::DEPTH {
            let previous = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
            slot = builder.slot(previous);
        }
        let last = builder.global(BodyId::ROOT, slot);
        let root = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
        let graph = Graph::new(builder.finish(root));
        assert!(graph.global(last).origin().is_none());
        crate::eval::Machine::global(&graph, last).run().unwrap();
        assert!(graph.global(last).origin().is_some());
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
            evaluate(builder.finish(root)).unwrap().to_string(),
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
                    keys: Box::default(),
                    dynamic: Vec::new(),
                    shape: shape.clone(),
                    spreads: Vec::new(),
                    fields: vec![FieldSource::Slot(SlotRef::local(slot))],
                    definitions: None,
                }),
                span(0),
            );
        }
        let value = evaluate(builder.finish(inner)).unwrap();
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
                keys: Box::default(),
                dynamic: Vec::new(),
                shape: shape(&["a", "b"]),
                spreads: Vec::new(),
                fields: vec![
                    FieldSource::Slot(SlotRef::local(a)),
                    FieldSource::Slot(SlotRef::local(b)),
                ],
                definitions: None,
            }),
            span(0),
        );
        let three = int(&mut builder, 3);
        let new_b = builder.slot(three);
        let copy = builder.add(
            NodeKind::Object(ObjectNode {
                keys: Box::default(),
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
                definitions: None,
            }),
            span(0),
        );
        let field = builder.add(NodeKind::Field(copy, 1), span(0));
        assert_eq!(evaluate(builder.finish(field)).unwrap().to_string(), "3");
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
    fn a_length_keeps_the_identity_of_a_discarded_buffer() {
        let mut builder = ProgramBuilder::new();
        let text = builder.add(
            NodeKind::Const(Value::String("x".repeat(512 * 1024).into())),
            span(0),
        );
        let source = builder.slot(text);
        let load = builder.add(NodeKind::Load(SlotRef::local(source)), span(0));
        let len = builder.add(NodeKind::Builtin(Builtin::StringLength, load), span(0));
        let slot = builder.slot(len);
        let result = builder.global(BodyId::ROOT, slot);
        let root = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
        let program = std::sync::Arc::new(builder.finish(root));
        let graph = Graph::new(program.clone());
        let value = LazyValue(graph.global(result));
        let length = crate::eval::Machine::global(&graph, result).run().unwrap();
        assert_eq!(length.to_string(), "524288");
        {
            let mut state = value.0.lock();
            let lazy::Made::Kept(lazy::Kept::Slot { env, .. }) = state.made() else {
                panic!("the length kept its recipe");
            };
            assert!(env[0].computed().is_none());
        }
        let fresh = Graph::new(program);
        assert_eq!(
            graph.identity(&value),
            fresh.identity(&LazyValue(fresh.global(result)))
        );
    }

    #[test]
    fn a_deep_static_list_does_not_force_an_identity_while_building_its_outer_slot() {
        let mut builder = ProgramBuilder::new();
        let list = nested_list(&mut builder, crate::value_identity::DEPTH as usize * 2);
        let slot = builder.slot(list);
        let outer = builder.global(BodyId::ROOT, slot);
        let root = builder.add(NodeKind::Load(SlotRef::local(slot)), span(0));
        let program = std::sync::Arc::new(builder.finish(root));
        let graph = Graph::new(program.clone());
        let value = LazyValue(graph.global(outer));
        crate::eval::Machine::global(&graph, outer).run().unwrap();
        assert!(value.0.computed().is_some());
        assert!(value.0.origin().is_none());

        // Asking after evaluation must still give the pending recipe's hash.
        let fresh = Graph::new(program);
        assert_eq!(
            graph.identity(&value),
            fresh.identity(&LazyValue(fresh.global(outer)))
        );
        assert!(value.0.origin().is_some());
    }

    #[test]
    fn deeply_nested_lists_are_computed_shown_and_dropped_without_overflowing() {
        let mut builder = ProgramBuilder::new();
        let list = nested_list(&mut builder, 1_000_000);
        let value = evaluate(builder.finish(list)).unwrap();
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
        let value = evaluate(builder.finish(equal)).unwrap();
        assert!(matches!(value, Value::Bool(true)));
    }

    /// A host's data for the tests: a thing with a number, which is its
    /// identity.
    struct Thing(u64);

    impl HostData for Thing {
        fn identity(&self) -> Identity {
            Identity::from_bytes(&self.0.to_le_bytes())
        }

        fn debug(&self) -> String {
            format!("Thing({})", self.0)
        }
    }

    /// A value of the `extern type` `Thing`, declared with the number 7.
    fn thing(number: u64) -> Value {
        Value::Extern(ExternValue::new_checked_elsewhere(
            Mark {
                id: MarkId::Distinct(7),
                shown: "Thing".into(),
            },
            std::sync::Arc::new(Thing(number)),
        ))
    }

    #[test]
    fn values_from_a_host_are_equal_by_type_and_identity() {
        let compare = |a: u64, b: u64| {
            let mut builder = ProgramBuilder::new();
            let left = builder.add(NodeKind::Const(thing(a)), span(0));
            let right = builder.add(NodeKind::Const(thing(b)), span(0));
            let equal = builder.add(
                NodeKind::Compare(CmpOp::Eq, CmpKind::Deep, left, right),
                span(0),
            );
            evaluate(builder.finish(equal)).unwrap().to_string()
        };
        assert_eq!(compare(1, 1), "true");
        assert_eq!(compare(1, 2), "false");
        // Inside a list, compared item by item.
        let mut builder = ProgramBuilder::new();
        let lists: Vec<NodeId> = [1, 1]
            .iter()
            .map(|number| {
                let item = builder.add(NodeKind::Const(thing(*number)), span(0));
                let slot = builder.slot(item);
                builder.add(
                    NodeKind::List(ListNode {
                        spreads: Vec::new(),
                        items: vec![ListSource::Slot(SlotRef::local(slot))],
                    }),
                    span(0),
                )
            })
            .collect();
        let equal = builder.add(
            NodeKind::Compare(CmpOp::Eq, CmpKind::Deep, lists[0], lists[1]),
            span(0),
        );
        assert_eq!(evaluate(builder.finish(equal)).unwrap().to_string(), "true");
    }

    /// Every lazy value holds a value, so a larger value makes every
    /// program take more memory: a host's data, held inline, once made
    /// each value twice as large, and a run of 3,000 directories 12 MB
    /// larger.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_value_is_no_larger_than_five_words() {
        assert!(std::mem::size_of::<Value>() <= 40);
    }

    /// Every node of a program holds its kind, as large as its largest, an
    /// object's, so a larger kind makes every program take more memory: an
    /// object's definitions held in a list of their own made each node 24
    /// bytes larger, and a run of 3,000 directories 20 MB larger.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn a_node_is_no_larger_than_thirteen_words() {
        assert!(std::mem::size_of::<crate::ir::NodeKind>() <= 104);
    }

    #[test]
    fn a_value_from_a_host_is_shown_as_its_host_shows_it_and_carries_its_mark() {
        let value = thing(3);
        assert_eq!(value.to_string(), "Thing(3)");
        assert_eq!(value.to_text(), None);
        assert_eq!(
            value
                .marks()
                .map(|mark| mark.id.clone())
                .collect::<Vec<_>>(),
            [MarkId::Distinct(7)]
        );
        let mut builder = ProgramBuilder::new();
        let operand = builder.add(NodeKind::Const(value), span(0));
        let is = builder.add(
            NodeKind::Is(
                vec![crate::ir::TypeTest::Mark(MarkId::Distinct(7))],
                operand,
            ),
            span(0),
        );
        assert_eq!(evaluate(builder.finish(is)).unwrap().to_string(), "true");
    }

    /// An `extern type`'s declaration holds its mark: a value is of the
    /// type exactly when it is a host's value with that mark, and a
    /// distinct type's value with the same number is not.
    #[test]
    fn a_value_is_of_an_extern_type_when_a_host_made_it_with_its_mark() {
        use crate::types::{RtNamed, RtType, TypeDef, TypeDefKind};
        let test = |value: Value, mark: u64| {
            let mut builder = ProgramBuilder::new();
            let def = builder.add_type_def(TypeDef {
                sealed: false,
                name: "Thing".into(),
                kind: TypeDefKind::Extern(MarkId::Distinct(mark)),
                target: RtType::Any,
            });
            let ty = RtType::Named(std::sync::Arc::new(RtNamed {
                def,
                name: "Thing".into(),
                args: Vec::new(),
            }));
            let value = builder.add(NodeKind::Const(value), span(0));
            let ty = builder.add(
                NodeKind::Const(Value::Type(std::sync::Arc::new(ty))),
                span(0),
            );
            let is = builder.add(
                NodeKind::TestType {
                    value,
                    ty,
                    check_signatures: false,
                },
                span(0),
            );
            evaluate(builder.finish(is)).unwrap().to_string()
        };
        assert_eq!(test(thing(1), 7), "true");
        assert_eq!(test(thing(1), 8), "false");
        assert_eq!(test(Value::Int(Int::from(7)), 7), "false");
        let distinct = Value::Marked(std::sync::Arc::new(crate::value::Marked::new(
            Mark {
                id: MarkId::Distinct(7),
                shown: "Thing".into(),
            },
            Value::Int(Int::from(1)),
            None,
        )));
        assert_eq!(test(distinct, 7), "false");
    }

    #[test]
    fn a_value_from_a_host_is_a_key_by_its_type_and_identity() {
        assert!(Key::from_value(thing(1)).same(&Key::from_value(thing(1))));
        assert!(!Key::from_value(thing(1)).same(&Key::from_value(thing(2))));
        assert!(!Key::from_value(thing(1)).same(&Key::from_value(Value::Int(Int::from(1)))));
        assert_eq!(&*Key::from_value(thing(4)).written(), "[Thing(4)]");
        // Inside a key, by the same.
        let list = |number: u64| {
            let mut builder = ProgramBuilder::new();
            let item = builder.add(NodeKind::Const(thing(number)), span(0));
            let slot = builder.slot(item);
            let list = builder.add(
                NodeKind::List(ListNode {
                    spreads: Vec::new(),
                    items: vec![ListSource::Slot(SlotRef::local(slot))],
                }),
                span(0),
            );
            Key::from_value(evaluate(builder.finish(list)).unwrap())
        };
        assert!(list(5).same(&list(5)));
        assert!(!list(5).same(&list(6)));
        // An object finds a field by one.
        let mut builder = ProgramBuilder::new();
        let key = builder.add(NodeKind::Const(thing(8)), span(0));
        let one = int(&mut builder, 1);
        let value = builder.slot(one);
        let object = builder.add(
            NodeKind::Object(ObjectNode {
                keys: Box::new([key]),
                dynamic: vec![crate::ir::Dynamic::Entry {
                    key: 0,
                    value: SlotRef::local(value),
                    before: 0,
                }],
                shape: shape(&[]),
                spreads: Vec::new(),
                fields: Vec::new(),
                definitions: None,
            }),
            span(0),
        );
        let same = builder.add(NodeKind::Const(thing(8)), span(0));
        let found = builder.add(
            NodeKind::Lookup {
                object,
                key: same,
                filter: std::sync::Arc::new(KeyFilter {
                    keys: Vec::new(),
                    tests: vec![None],
                }),
                optional: true,
            },
            span(0),
        );
        assert_eq!(evaluate(builder.finish(found)).unwrap().to_string(), "1");
    }

    /// What the checker is to lower a small block of ordered code to, as
    /// the plan's step 9 does it, and its pieces: the IR a body of ordered
    /// statements becomes, written out here so that the runtime's track
    /// and the checker's agree on it. In GCSL:
    ///
    /// ```gcsl
    /// extern fn write(text: String) -> {}
    /// extern fn read() -> Int
    ///
    /// fn f() -> Int {
    ///     write("a")
    ///     let x = read()
    ///     write("b")
    ///     x + 1
    /// }
    ///
    /// f()
    /// ```
    ///
    /// Each `extern fn` is a function whose body's entry is a
    /// [`NodeKind::Operation`] reading the body's inputs. Each ordered
    /// statement of `f`, and the ordered `let`, is a slot; the slots are
    /// steps of a [`NodeKind::Guarded`], in the order written, before the
    /// block's value, so that the block runs them in order before it gives
    /// its value. That is the reviewer's ruling 8: ordered code lowered as
    /// guard steps, not as a node of its own.
    struct OrderedBlock {
        program: Program,
        /// The body of `f`.
        f: BodyId,
        /// The slots of `f`'s steps, in the order written.
        steps: [crate::ir::Slot; 3],
        write: crate::ir::OpId,
        read: crate::ir::OpId,
    }

    fn ordered_block() -> OrderedBlock {
        use crate::ir::Operation;
        use crate::types::RtType;

        let mut builder = ProgramBuilder::new();
        let write = builder.add_operation(Operation {
            name: "test:write".into(),
            ordered: true,
            params: vec![RtType::String],
            param_names: vec!["text".into()],
            result: RtType::Object(std::sync::Arc::new(crate::types::RtObject {
                fields: Vec::new(),
                rests: Vec::new(),
            })),
            throws: Vec::new(),
        });
        let read = builder.add_operation(Operation {
            name: "test:read".into(),
            ordered: true,
            params: Vec::new(),
            param_names: Vec::new(),
            result: RtType::Int,
            throws: Vec::new(),
        });
        // The two `extern fn`s, each a function of the root body.
        let extern_fn = |builder: &mut ProgramBuilder, name: &str, op, inputs: usize| {
            let body = builder.begin_body(inputs);
            let inputs = (0..inputs)
                .map(|index| SlotRef::local(builder.input(index)))
                .collect();
            let entry = builder.add(NodeKind::Operation { op, inputs }, span(0));
            builder.set_entry(body, entry);
            builder.end_body();
            let closure = builder.add(
                NodeKind::Closure {
                    body,
                    up: 0,
                    name: name.into(),
                    this: None,
                },
                span(0),
            );
            (body, builder.slot(closure))
        };
        let (write_body, write_fn) = extern_fn(&mut builder, "write", write, 1);
        let (read_body, read_fn) = extern_fn(&mut builder, "read", read, 0);
        // `f`, whose steps call them.
        let f = builder.begin_body(0);
        let call = |builder: &mut ProgramBuilder, callee: crate::ir::Slot, args: Vec<_>| {
            let callee = builder.add(
                NodeKind::Load(SlotRef {
                    up: 1,
                    slot: callee,
                }),
                span(0),
            );
            let call = builder.add(NodeKind::Call { callee, args }, span(0));
            builder.slot(call)
        };
        let a = builder.add(NodeKind::Const(Value::String("a".into())), span(0));
        let a = builder.slot(a);
        let first = call(&mut builder, write_fn, vec![Some(SlotRef::local(a))]);
        let x = call(&mut builder, read_fn, Vec::new());
        let b = builder.add(NodeKind::Const(Value::String("b".into())), span(0));
        let b = builder.slot(b);
        let second = call(&mut builder, write_fn, vec![Some(SlotRef::local(b))]);
        let steps: Vec<NodeId> = [first, x, second]
            .iter()
            .map(|slot| builder.add(NodeKind::Load(SlotRef::local(*slot)), span(0)))
            .collect();
        let x_again = builder.add(NodeKind::Load(SlotRef::local(x)), span(0));
        let one = int(&mut builder, 1);
        let value = builder.add(
            NodeKind::Arith(ArithOp::Add, NumKind::Int, x_again, one),
            span(0),
        );
        let entry = builder.add(
            NodeKind::Guarded(steps.into_iter().chain([value]).collect()),
            span(0),
        );
        builder.set_entry(f, entry);
        builder.end_body();
        let closure = builder.add(
            NodeKind::Closure {
                body: f,
                up: 0,
                name: "f".into(),
                this: None,
            },
            span(0),
        );
        let f_fn = builder.slot(closure);
        let callee = builder.add(NodeKind::Load(SlotRef::local(f_fn)), span(0));
        let root = builder.add(
            NodeKind::Call {
                callee,
                args: Vec::new(),
            },
            span(0),
        );
        let program = builder.finish(root);
        // The bodies of the `extern fn`s read their inputs.
        for (body, inputs) in [(write_body, 1), (read_body, 0)] {
            let entry = program
                .fragment(program.entry())
                .body(body)
                .entry_captures();
            assert_eq!(entry.len(), inputs);
        }
        OrderedBlock {
            program,
            f,
            steps: [first, x, second],
            write,
            read,
        }
    }

    #[test]
    fn a_block_of_ordered_code_is_lowered_to_guard_steps_in_the_order_written() {
        let block = ordered_block();
        let code = block.program.fragment(block.program.entry());
        let body = code.body(block.f);
        let NodeKind::Guarded(nodes) = &code.node(body.entry_node().unwrap()).kind else {
            panic!("an ordered block's value is guarded by its steps");
        };
        let (value, steps) = nodes.split_last().unwrap();
        assert!(matches!(code.node(*value).kind, NodeKind::Arith(..)));
        // Each step reads its slot, in the order written.
        let read: Vec<crate::ir::Slot> = steps
            .iter()
            .map(|step| match code.node(*step).kind {
                NodeKind::Load(slot) if slot.up == 0 => slot.slot,
                ref other => panic!("a step reads its slot, not {other:?}"),
            })
            .collect();
        assert_eq!(read, block.steps);
        // Each slot calls an `extern fn`: a function whose body's entry is
        // an operation, ordered, the first and last `write` and the second
        // `read`.
        let ops: Vec<crate::ir::OpId> = block
            .steps
            .iter()
            .map(|slot| {
                let NodeKind::Call { callee, .. } =
                    code.node(body.initializer(*slot).unwrap()).kind
                else {
                    panic!("a step is a call");
                };
                let NodeKind::Load(function) = code.node(callee).kind else {
                    panic!("of a function read from around it");
                };
                let root = code.body(BodyId::ROOT);
                let NodeKind::Closure { body: called, .. } =
                    code.node(root.initializer(function.slot).unwrap()).kind
                else {
                    panic!("which is an `extern fn`");
                };
                let entry = code.body(called).entry_node().unwrap();
                let NodeKind::Operation { op, .. } = code.node(entry).kind else {
                    panic!("whose body is an operation");
                };
                assert!(block.program.operation(op).ordered);
                op
            })
            .collect();
        assert_eq!(ops, [block.write, block.read, block.write]);
        assert_eq!(block.program.operation_count(), 2);
    }

    #[test]
    fn ordered_calls_are_numbered_on_their_main_line_in_the_order_written() {
        use crate::operation::tests::{Host, outcome};
        use crate::{Need, RawAnswer};

        let block = ordered_block();
        let host = Host::new(vec![vec![Need::Complete], vec![]], |call| {
            RawAnswer::Value(match call.operation().name.as_ref() {
                "test:read" => Value::Int(Int::from(41)),
                _ => Value::Object(Object::new(shape(&[]), Box::new([]))),
            })
        });
        let value = outcome(block.program, host.clone()).unwrap();
        assert_eq!(value.to_string(), "42");
        assert_eq!(
            host.calls(),
            [r#"write("a") #0"#, "read() #1", r#"write("b") #2"#]
        );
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
                    keys: Box::default(),
                    dynamic: Vec::new(),
                    shape: shape.clone(),
                    spreads: Vec::new(),
                    fields: vec![FieldSource::Slot(SlotRef::local(slot))],
                    definitions: None,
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
        let value = evaluate(builder.finish(inner)).unwrap();
        assert!(value.to_string().starts_with("[{ a = [{ a = "));
        drop(value);
    }
}
