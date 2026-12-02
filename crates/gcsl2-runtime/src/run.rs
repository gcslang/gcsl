//! A request into a program: a host asking its graph for one value.
//!
//! A [`Run`] owns its work and its main line, so that it can be kept
//! between steps and moved between threads: see
//! `docs/design/effects-and-requests.md`, section 3. A step runs the work
//! on the calling thread until it finishes, or until it needs a result a
//! host has not given yet. Every call is issued to the graph's
//! [`Issue`](crate::Issue) on that thread, which answers at once, perhaps
//! with a [`Pending`](crate::Pending) result.
//!
//! A run that waits has been cut at every value it was computing, so that
//! each value holds its own work, which any run that needs the value takes
//! up once what it waits for is settled. The run keeps only what is below
//! them. Stepping it again takes the lowest value up, if it can.
//!
//! # Strands
//!
//! A run reports every result it has found that it needs, all at once, so
//! that a host can work on them together. When its strand stops, the run
//! computes each value that strand will certainly need when it goes on, on
//! a strand of its own, in turn on the same thread: the parts of a value it
//! is computing in full, and the arguments a host needs before it issues a
//! call. Each may stop too, for another result, and find more such values.
//! So `link([compile(a), compile(b), compile(c)])` stops once, needing all
//! three.
//!
//! A strand of its own is only begun once the run's strand has stopped, and
//! been cut, so that no value is being computed on this thread when it
//! runs. What it computes stays in the values, as a value's work does,
//! however it ends: its outcome is not kept, and the strand is let go
//! when it stops. A value computed in full on it fails, or is computed,
//! there, and the run's strand gives that failure where it needs the value,
//! in the value's own context, as it would a value it found failed. The
//! next step finds again what the run's strand will need, from what it then
//! waits for, so nothing is kept between steps but the run's own strand.
//! See `docs/design/effects-and-requests.md`, "What a strand is".

use std::collections::HashSet;
use std::sync::Arc;

use crate::error::EvalError;
use crate::eval::{Machine, Needed, Stopped, Strand};
use crate::graph::Graph;
use crate::operation::{Line, RawDemand};
use crate::value::Value;

/// A request into a program's graph: what it computes, and the main line
/// its ordered calls are numbered on.
pub struct Run {
    graph: Arc<Graph>,
    line: Arc<Line>,
    /// What is left to do, until it has finished.
    strand: Option<Strand>,
}

/// Dropping a run abandons it: the work of each value it was computing
/// stays in the value, for any run that needs it, and the `try`s of its
/// own work, below them, finish.
impl Drop for Run {
    fn drop(&mut self) {
        if let Some(strand) = &self.strand {
            strand.abandon();
        }
    }
}

/// Why a step of a [`Run`] stopped.
#[derive(Debug)]
pub enum RunStop {
    /// The run must wait for these calls: every one it has found that it
    /// needs, what its own strand waits for first. Step it again once one
    /// is settled. Stepping it before only stops it again.
    Waiting(Vec<RawDemand>),
    /// The run finished, with its value computed in full, or failed.
    Finished(Result<Value, EvalError>),
}

impl Run {
    /// A run that computes the value of `graph`'s program in full.
    pub fn new(graph: Arc<Graph>) -> Self {
        Self {
            line: Line::new(),
            strand: Some(Strand::root(&graph)),
            graph,
        }
    }

    /// Runs it, on this thread, until it stops.
    ///
    /// # Panics
    ///
    /// If it has finished already.
    pub fn step(&mut self) -> RunStop {
        let strand = self
            .strand
            .take()
            .expect("a run that has finished is not stepped again");
        let machine = Machine::resume(&self.graph, strand, self.line.clone(), false);
        match machine.run_until_stopped() {
            Stopped::Finished(outcome) => RunStop::Finished(outcome),
            Stopped::Waiting(strand, demand, needed) => {
                self.strand = Some(strand);
                let mut demands = vec![demand];
                self.help(needed, &mut demands);
                RunStop::Waiting(demands)
            }
        }
    }

    /// Computes each value of `needed`, the values the run's strand will
    /// need, on a strand of its own, and each value those strands will need
    /// when they stop, adding to `demands` each call one waits for that is
    /// not there already.
    fn help(&self, mut needed: Vec<Needed>, demands: &mut Vec<RawDemand>) {
        let mut begun = HashSet::new();
        let mut next = 0;
        while let Some(wanted) = needed.get(next) {
            next += 1;
            if wanted.lazy.computed().is_some() || !begun.insert(wanted.lazy.address()) {
                continue;
            }
            let machine = Machine::needing(&self.graph, wanted.clone(), self.line.clone());
            // A strand that finishes, or fails, leaves what it computed in
            // the values; one that stops leaves its work in them.
            if let Stopped::Waiting(_, demand, more) = machine.run_until_stopped() {
                if demands.iter().all(|known| known.call != demand.call) {
                    demands.push(demand);
                }
                needed.extend(more);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::int::Int;
    use crate::ir::{ArithOp, CmpKind, CmpOp, NodeKind, NumKind, Program, ProgramBuilder, SlotRef};
    use crate::operation::tests::{
        Deferred, ERROR, Host, call, declare, drive, failed, failed_type, int, outcome, place,
        string, try_catch,
    };
    use crate::types::RtType;
    use crate::{Need, RawAnswer};

    /// A host whose one operation answers `1`.
    fn answering_one() -> Arc<Host> {
        Host::new(vec![vec![]], |_| RawAnswer::Value(Value::Int(Int::from(1))))
    }

    /// A program whose value is the last of `count` values, each one more
    /// than the one before, the first of which is `read()`: so a chain of
    /// values each needing the next, which waits at its end.
    fn chain_of_waits(count: usize) -> Program {
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let first = call(&mut builder, SlotRef::local(read), &[], 10);
        let mut last = builder.slot(first);
        for _ in 0..count {
            let load = builder.add(NodeKind::Load(SlotRef::local(last)), place(20));
            let one = int(&mut builder, 1);
            let next = builder.add(
                NodeKind::Arith(ArithOp::Add, NumKind::Int, load, one),
                place(30),
            );
            last = builder.slot(next);
        }
        let root = builder.add(NodeKind::Load(SlotRef::local(last)), place(40));
        builder.finish(root)
    }

    /// Runs `body` on a thread with a stack of 256 KiB: too small for code
    /// that recurses once for each of ten thousand values.
    fn on_a_small_stack(body: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(body)
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn a_long_chain_of_values_that_wait_is_cut_and_taken_up_without_recursing() {
        on_a_small_stack(|| {
            let later = Deferred::new(answering_one());
            let graph = Arc::new(Graph::with_operations(
                chain_of_waits(10_000),
                later.clone(),
            ));
            let mut run = Run::new(graph);
            let (outcome, stops) = drive(&mut run, |_| {
                later.give();
            });
            assert_eq!(outcome.unwrap().to_string(), "10001");
            assert_eq!(stops, 1);
        });
    }

    #[test]
    fn a_long_chain_of_values_that_wait_is_dropped_without_recursing() {
        on_a_small_stack(|| {
            let later = Deferred::new(answering_one());
            let graph = Arc::new(Graph::with_operations(chain_of_waits(10_000), later));
            let mut run = Run::new(graph);
            assert!(matches!(run.step(), RunStop::Waiting(_)));
            // The run, and the graph's values with it, holding the work of
            // each value of the chain.
            drop(run);
        });
    }

    #[test]
    fn a_deep_recursion_that_waits_at_its_bottom_is_taken_up_again() {
        // fn f(n) = if n == 0 { read() } else { let r = f(n - 1); r + 1 }
        // and the program's value `f(10000)`: each call needs its own value
        // `r`, so the strand is cut into a piece for each call, holding the
        // call's return.
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let body = builder.begin_body(1);
        let n = SlotRef::local(builder.input(0));
        let load_n = builder.add(NodeKind::Load(n), place(0));
        let zero = int(&mut builder, 0);
        let done = builder.add(
            NodeKind::Compare(CmpOp::Eq, CmpKind::Int, load_n, zero),
            place(0),
        );
        let bottom = call(&mut builder, SlotRef { up: 1, slot: read }, &[], 10);
        let load_n = builder.add(NodeKind::Load(n), place(0));
        let one = int(&mut builder, 1);
        let less = builder.add(
            NodeKind::Arith(ArithOp::Sub, NumKind::Int, load_n, one),
            place(0),
        );
        // The function refers to itself by making itself again, from the
        // slots around it.
        let itself = builder.add(
            NodeKind::Closure {
                body,
                up: 1,
                name: "f".into(),
                this: None,
            },
            place(0),
        );
        let itself = builder.slot(itself);
        let deeper = call(&mut builder, SlotRef::local(itself), &[less], 50);
        let r = builder.slot(deeper);
        let load_r = builder.add(NodeKind::Load(SlotRef::local(r)), place(60));
        let one = int(&mut builder, 1);
        let more = builder.add(
            NodeKind::Arith(ArithOp::Add, NumKind::Int, load_r, one),
            place(0),
        );
        let entry = builder.add(
            NodeKind::If {
                condition: done,
                branches: [bottom, more],
            },
            place(0),
        );
        builder.set_entry(body, entry);
        builder.end_body();
        let closure = builder.add(
            NodeKind::Closure {
                body,
                up: 0,
                name: "f".into(),
                this: None,
            },
            place(0),
        );
        let f = builder.slot(closure);
        let depth = int(&mut builder, 10_000);
        let root = call(&mut builder, SlotRef::local(f), &[depth], 70);
        let value = outcome(builder.finish(root), answering_one()).unwrap();
        assert_eq!(value.to_string(), "10001");
    }

    #[test]
    fn a_run_dropped_while_it_waits_leaves_its_work_for_another_run() {
        // `let x = read() + 1`, a slot of the program's top, which every run
        // shares, and the program's value `x`.
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let made = call(&mut builder, SlotRef::local(read), &[], 10);
        let one = int(&mut builder, 1);
        let sum = builder.add(
            NodeKind::Arith(ArithOp::Add, NumKind::Int, made, one),
            place(0),
        );
        let x = builder.slot(sum);
        let root = builder.add(NodeKind::Load(SlotRef::local(x)), place(20));
        let host = answering_one();
        let later = Deferred::new(host.clone());
        let graph = Arc::new(Graph::with_operations(builder.finish(root), later.clone()));
        let mut first = Run::new(graph.clone());
        let RunStop::Waiting(waited) = first.step() else {
            panic!("the first run waits");
        };
        drop(first);
        // A second run waits for the same call, which is not issued again.
        let mut second = Run::new(graph);
        let RunStop::Waiting(again) = second.step() else {
            panic!("the second run waits too");
        };
        assert_eq!(again[0].call, waited[0].call);
        assert_eq!(later.give(), 1);
        let RunStop::Finished(outcome) = second.step() else {
            panic!("the second run takes the work up and finishes it");
        };
        assert_eq!(outcome.unwrap().to_string(), "2");
        assert_eq!(host.calls(), ["read()"]);
    }

    #[test]
    fn a_try_cut_in_shared_work_catches_on_the_run_that_takes_it_up() {
        // `let g = try fail("x") catch 0`, a slot of the program's top, and
        // the program's value `g`. The first run begins `g`, and so the
        // `try`, and is dropped while it waits; the second finishes both.
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let fail = declare(
            &mut builder,
            "fail",
            false,
            vec![RtType::String],
            RtType::Int,
            vec![failed_type()],
        );
        let tried = try_catch(
            &mut builder,
            |builder| {
                let x = string(builder, "x");
                call(builder, SlotRef { up: 1, slot: fail }, &[x], 10)
            },
            0,
        );
        let g = builder.slot(tried);
        let root = builder.add(NodeKind::Load(SlotRef::local(g)), place(20));
        let later = Deferred::new(Host::new(vec![vec![Need::Complete]], |_| {
            RawAnswer::Error(failed("it failed"))
        }));
        let graph = Arc::new(Graph::with_operations(builder.finish(root), later.clone()));
        let mut first = Run::new(graph.clone());
        assert!(matches!(first.step(), RunStop::Waiting(_)));
        drop(first);
        assert_eq!(later.give(), 1);
        let mut second = Run::new(graph);
        let RunStop::Finished(outcome) = second.step() else {
            panic!("the second run finishes");
        };
        assert_eq!(outcome.unwrap().to_string(), "0");
    }
}
