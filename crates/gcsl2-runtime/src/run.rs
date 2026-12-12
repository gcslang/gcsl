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
//!
//! # The main line
//!
//! The ordered calls a run issues are numbered on its main line, which its
//! strands share. A run can go on ahead of an ordered call whose result is
//! pending, issuing the calls written after it (see [`crate::eval`],
//! "Ordered calls"), and finishes only once each such call's step has. If
//! one of those calls is then found to have failed, the calls issued after
//! it were overtaken: a host that keeps the order does not perform them,
//! and [`Run::overtaken`] says which they were.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};

use crate::error::EvalError;
use crate::eval::{Machine, Needed, Stopped, Strand};
use crate::graph::Graph;
use crate::ir::{BodyId, DefinitionProperties, FragmentId};
use crate::operation::{CallId, Demands, LazyValue, Line, Need, RawDemand};
use crate::value::Value;

/// A request into a program's graph: what it computes, and the main line
/// its ordered calls are numbered on.
pub struct Run {
    graph: Arc<Graph>,
    line: Arc<Line>,
    /// What is left to do, until it has finished.
    strand: Option<Strand>,
    /// Whether to cut its strand at every value, as the runtime's own
    /// cut-check tests do, and, outside them, as `GCSL2_CUT_CHECK` asks,
    /// so that a crate's tests can run every request through cuts.
    #[cfg(feature = "cut-check")]
    cutting: bool,
}

/// Whether runs outside the runtime's own tests cut: see [`Run`].
#[cfg(feature = "cut-check")]
fn cutting() -> bool {
    std::env::var_os("GCSL2_CUT_CHECK").is_some()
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
    /// A run that computes a value of this graph, optionally in full.
    pub fn for_value(graph: Arc<Graph>, value: LazyValue, complete: bool) -> Self {
        let needed = Needed {
            lazy: value.0,
            prepare: if complete { Need::Complete } else { Need::Look },
            need: None,
            calls: 0,
            below: Default::default(),
        };
        Self {
            line: Line::new(),
            strand: Some(if complete {
                Strand::needing(needed)
            } else {
                Strand::looking(needed)
            }),
            #[cfg(feature = "cut-check")]
            cutting: cutting(),
            graph,
        }
    }

    /// A run that computes the value of `graph`'s program in full.
    pub fn new(graph: Arc<Graph>) -> Self {
        Self {
            line: Line::new(),
            strand: Some(Strand::root(&graph)),
            #[cfg(feature = "cut-check")]
            cutting: cutting(),
            graph,
        }
    }

    /// Runs it, on this thread, until it stops.
    ///
    /// # Panics
    ///
    /// If it has finished already.
    pub fn step(&mut self) -> RunStop {
        self.drive(None)
    }

    /// Like [`Self::step`], recording the work this step performs,
    /// including strands started to discover further demands.
    pub fn step_profiled(&mut self, profile: &mut crate::EvaluationProfile) -> RunStop {
        self.drive(Some(profile))
    }

    fn drive(&mut self, mut profile: Option<&mut crate::EvaluationProfile>) -> RunStop {
        let strand = self
            .strand
            .take()
            .expect("a run that has finished is not stepped again");
        #[cfg(feature = "cut-check")]
        let cutting = self.cutting;
        #[cfg(not(feature = "cut-check"))]
        let cutting = false;
        let machine = Machine::resume(&self.graph, strand, self.line.clone(), cutting)
            .profiling(profile.as_deref_mut());
        match machine.run_until_stopped() {
            Stopped::Finished(outcome) => RunStop::Finished(outcome),
            Stopped::Waiting(strand, mut demands, needed) => {
                self.strand = Some(strand);
                self.help(needed, &mut demands, profile);
                RunStop::Waiting(demands)
            }
        }
    }

    /// The ordered calls issued on its main line that a call before them
    /// overtook, found since this was last asked: calls issued while the
    /// run went on ahead of an earlier call's pending result, which was
    /// then found to have failed. A host that keeps the order performs none
    /// of them. This includes pending ordered calls of cancelled parallel
    /// branches. Calls shared with other readers stay live. Ask after each stop.
    ///
    /// The entry's ordered calls are numbered on a line of the graph's own,
    /// whichever run computes them, and the calls found overtaken on it are
    /// told to the first run that asks.
    pub fn overtaken(&mut self) -> Vec<CallId> {
        let mut overtaken = self.line.overtaken();
        overtaken.extend(self.graph.entry_line().overtaken());
        overtaken
    }

    /// Computes each value of `needed`, the values the run's strand will
    /// need, on a strand of its own, and each value those strands will need
    /// when they stop, adding to `demands` each call one waits for that is
    /// not there already.
    fn help(
        &self,
        mut needed: Vec<Needed>,
        demands: &mut Vec<RawDemand>,
        mut profile: Option<&mut crate::EvaluationProfile>,
    ) {
        let mut begun = HashSet::with_capacity(needed.len());
        let mut demands = Demands::new(demands);
        // One scratch trace for this stop, shared by all simple waits.
        let mut steps = Vec::new();
        let mut next = 0;
        while let Some(wanted) = needed.get(next) {
            next += 1;
            if (wanted.prepare == Need::Look && wanted.lazy.computed().is_some())
                || !begun.insert((wanted.lazy.address(), wanted.prepare))
            {
                continue;
            }
            // An already suspended value may still wait on the same
            // pending call, with nothing else to discover. No new
            // strand is needed just to repeat that demand.
            if let Some(demand) = wanted.waiting(&self.line, self.graph.entry_line(), &mut steps) {
                demands.add(demand.call, || demand);
                continue;
            }
            let machine = Machine::needing(&self.graph, wanted.clone(), self.line.clone())
                .profiling(profile.as_deref_mut());
            // A strand that finishes, or fails, leaves what it computed in
            // the values; one that stops leaves its work in them.
            if let Stopped::Waiting(_, found, more) = machine.run_until_stopped() {
                for demand in found {
                    demands.add(demand.call, || demand);
                }
                needed.extend(more);
            }
        }
    }
}

/// The properties put on a definition: each property's key, as
/// `lib:timeout`, with its value.
pub type Properties = Arc<[(Arc<str>, Value)]>;

// The entry and body proper of a definition share a values body. Fragments
// can be reused across programs, so keep the values on the loaded graph.
type PropertyCell = Arc<OnceLock<Result<Properties, EvalError>>>;
pub(crate) type PropertyCache = Mutex<HashMap<(FragmentId, BodyId), PropertyCell>>;

impl Graph {
    /// Validate potentially fallible property conversions before exposing
    /// infallible metadata to a host. No request into the user program is
    /// needed. Successful checks populate the ordinary property cache.
    ///
    /// # Errors
    ///
    /// Returns the first failed conversion.
    pub fn validate_properties(&self) -> Result<(), EvalError> {
        for index in 0..self.program().fragment_count() {
            let id = FragmentId::new(index);
            let fragment = self.program().fragment(id);
            for (_, properties) in fragment.property_checks() {
                let entry = fragment
                    .body(properties.values)
                    .entry_node()
                    .expect("a property body has an entry");
                self.properties_for(id, properties, fragment.node(entry).span)?;
            }
        }
        Ok(())
    }

    pub(crate) fn properties_for(
        &self,
        fragment: FragmentId,
        properties: &DefinitionProperties,
        place: gcsl2_diagnostics::Span,
    ) -> Result<Properties, EvalError> {
        let cell = self
            .properties
            .get_or_init(Box::default)
            .lock()
            .expect("property cache is available")
            .entry((fragment, properties.values))
            .or_default()
            .clone();
        // Do not hold the table lock while computing a record.
        cell.get_or_init(|| compute_properties(self, fragment, properties, place))
            .clone()
    }
}

/// The properties put on the definition whose body is `body`, computed,
/// at `place`: each property's key, as `lib:timeout`, with its value, the
/// object of its arguments, or for a repeated one a list of them. `None`
/// if none are put on it. Their values are made by a body of their own,
/// which reads nothing and calls nothing, so this runs it to its end on
/// this thread, with no host.
pub fn definition_properties(
    graph: &Arc<Graph>,
    body: (crate::ir::FragmentId, crate::ir::BodyId),
    place: gcsl2_diagnostics::Span,
) -> Option<Result<Properties, EvalError>> {
    let properties = graph.program().fragment(body.0).properties(body.1)?;
    Some(graph.properties_for(body.0, properties, place))
}

fn compute_properties(
    graph: &Graph,
    fragment: FragmentId,
    properties: &DefinitionProperties,
    place: gcsl2_diagnostics::Span,
) -> Result<Properties, EvalError> {
    let function = crate::value::Function::new(
        "properties".into(),
        (fragment, properties.values),
        Box::new([]),
        None,
        false,
    );
    let call = crate::lazy::Lazy::call(function, Vec::new(), place, None, false);
    let strand = Strand::needing(Needed {
        lazy: call,
        prepare: Need::Complete,
        need: None,
        calls: 0,
        below: Default::default(),
    });
    let machine = Machine::resume(graph, strand, Line::new(), false);
    let Stopped::Finished(outcome) = machine.run_until_stopped() else {
        unreachable!("a property's value needs no host")
    };
    outcome.map(|value| {
        let Value::List(values) = value else {
            unreachable!("the checker makes a list of the values")
        };
        properties
            .keys
            .iter()
            .zip(values.known())
            .map(|((key, _), value)| (key.clone(), value.value().expect("computed in full")))
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::int::Int;
    use crate::ir::NodeId;
    use crate::ir::{ArithOp, CmpKind, CmpOp, NodeKind, NumKind, Program, ProgramBuilder, SlotRef};
    use crate::operation::tests::{
        Deferred, ERROR, Host, call, compared, declare, drive, failed, failed_type, int, outcome,
        place, string, try_catch,
    };
    use crate::types::RtType;
    use crate::{Need, RawAnswer, RawCall};

    #[test]
    fn a_primitive_computes_its_argument_when_work_is_cut_and_taken_up() {
        let mut builder = ProgramBuilder::new();
        let first = string(&mut builder, "a");
        let second = string(&mut builder, "é🙂");
        let joined = builder.add(
            NodeKind::Join(crate::ir::JoinKind::String, first, second),
            place(7),
        );
        let value = builder.add(
            NodeKind::Builtin(crate::Builtin::StringLength, joined),
            place(9),
        );
        let graph = Graph::new(Arc::new(builder.finish(value)));
        assert!(matches!(graph.evaluate().unwrap(), Value::Int(value) if value == Int::from(3)));
    }

    #[test]
    fn an_abort_bypasses_a_catch_when_work_is_cut_and_taken_up() {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let tried = try_catch(
            &mut builder,
            |builder| {
                let reason = string(builder, "stop");
                builder.add(NodeKind::Abort(reason), place(10))
            },
            7,
        );
        let graph = Graph::new(Arc::new(builder.finish(tried)));
        let failure = graph.evaluate().unwrap_err();
        assert!(failure.is_abort());
        assert_eq!(failure.span, place(10));
        assert_eq!(failure.to_diagnostic().message, "stop");
    }

    #[cfg(feature = "cut-check")]
    #[test]
    fn cutting_an_entry_look_that_receives_a_lazy_handle_keeps_its_result() {
        struct Relay {
            graph: std::sync::Weak<Graph>,
            deferred: bool,
            argument: std::sync::Mutex<Option<LazyValue>>,
        }
        impl crate::Issue for Relay {
            fn needs(&self, _: crate::ir::OpId) -> Vec<Need> {
                vec![Need::Lazy]
            }
            fn issue(&self, call: &RawCall<'_>) -> RawAnswer {
                let handle = call.args()[0].clone();
                *self.argument.lock().unwrap() = Some(handle.clone());
                if self.deferred {
                    let (pending, fulfil) = crate::Pending::new();
                    fulfil.handle(&self.graph.upgrade().unwrap(), handle);
                    RawAnswer::Pending(pending)
                } else {
                    RawAnswer::Handle(handle)
                }
            }
        }
        let mut builder = ProgramBuilder::new();
        let relay = declare(
            &mut builder,
            "relay",
            true,
            vec![RtType::Int],
            RtType::Int,
            vec![],
        );
        let one = int(&mut builder, 1);
        let sum = builder.add(
            NodeKind::Arith(ArithOp::Add, NumKind::Int, one, one),
            place(1),
        );
        let effect = call(&mut builder, SlotRef::local(relay), &[sum], 2);
        let root = ordered(&mut builder, &[effect], one);
        let ir = Arc::new(builder.finish(root));
        for deferred in [false, true] {
            crate::eval::cut::compare(
                |cutting| {
                    let mut relay = None;
                    let graph = Arc::new_cyclic(|graph| {
                        let host = Arc::new(Relay {
                            graph: graph.clone(),
                            deferred,
                            argument: std::sync::Mutex::new(None),
                        });
                        relay = Some(host.clone());
                        Graph::with_operations(ir.clone(), host)
                    });
                    let entry = graph.entry();
                    assert!(graph.contents_identity(&entry).is_none());
                    let mut run = Run::for_value(graph.clone(), entry.clone(), false);
                    run.cutting = cutting;
                    let RunStop::Finished(result) = run.step() else {
                        panic!("relay answers at once")
                    };
                    let argument = relay.unwrap().argument.lock().unwrap().take().unwrap();
                    // Each evaluation has a graph of its own, and the entry
                    // runs an ordered call, so its identity is local to its
                    // graph: compared by being local.
                    let fingerprints = [graph.identity(&entry), graph.identity(&argument)]
                        .map(|identity| identity.is_portable().then_some(identity));
                    let contents = [
                        graph.contents_identity(&entry),
                        graph.contents_identity(&argument),
                    ];
                    assert!(contents.iter().all(Option::is_some));
                    (result, fingerprints, contents)
                },
                |left, right| {
                    crate::eval::same_outcome(&left.0, &right.0)
                        && left.1 == right.1
                        && left.2 == right.2
                },
                |answer| format!("{answer:?}"),
            )
            .0
            .unwrap();
        }
    }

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

    /// A block of ordered code: each of `steps` a slot of the body being
    /// built, run in order, read at 0, before `value`.
    fn ordered(builder: &mut ProgramBuilder, steps: &[NodeId], value: NodeId) -> NodeId {
        let mut nodes: Vec<NodeId> = steps
            .iter()
            .map(|step| {
                let slot = builder.slot(*step);
                builder.add(NodeKind::Load(SlotRef::local(slot)), place(0))
            })
            .collect();
        nodes.push(value);
        builder.add(NodeKind::Guarded(nodes), place(0))
    }

    /// Declares the ordered `write(text: String) -> Int`, which throws
    /// `Error::Failed`, in the body being built.
    fn declare_write(builder: &mut ProgramBuilder) -> crate::ir::Slot {
        builder.set_error_family(ERROR);
        declare(
            builder,
            "write",
            true,
            vec![RtType::String],
            RtType::Int,
            vec![failed_type()],
        )
    }

    /// A call of `write(text)`, written at `at`, whose function is the
    /// slot `write` of the body `up` bodies out.
    fn write(
        builder: &mut ProgramBuilder,
        write: crate::ir::Slot,
        up: u32,
        text: &str,
        at: u32,
    ) -> NodeId {
        let text = string(builder, text);
        call(builder, SlotRef { up, slot: write }, &[text], at)
    }

    /// The calls of `write` a host was given, by their text, with their ids.
    type Written = std::sync::Mutex<Vec<(String, crate::CallId)>>;

    /// A host whose `write`, the first operation, answers `1`, or fails if
    /// its text starts with `bad`, and whose other operations, which take
    /// no arguments, answer as `other` does; and the calls of `write` it
    /// was given, by their text, with their ids.
    fn writing(
        ops: usize,
        other: impl Fn(&RawCall<'_>) -> RawAnswer + Send + Sync + 'static,
    ) -> (Arc<Host>, Arc<Written>) {
        let ids = Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = ids.clone();
        let mut needs = vec![Vec::new(); ops];
        needs[0] = vec![Need::Complete];
        let host = Host::new(needs, move |call| {
            if call.operation().name.as_ref() != "test:write" {
                return other(call);
            }
            let Some(Value::String(text)) = call.args()[0].value() else {
                unreachable!("`write` is given a string");
            };
            seen.lock().unwrap().push((text.to_string(), call.id()));
            if text.starts_with("bad") {
                RawAnswer::Error(failed(&text))
            } else {
                RawAnswer::Value(Value::Int(Int::from(1)))
            }
        });
        (host, ids)
    }

    /// The outcome of a run of `program` with `host`'s answers given later,
    /// each time it stops; how often it stopped; and the calls it found
    /// overtaken, once it finished.
    fn answered_later(
        program: Program,
        host: &Host,
    ) -> (Result<Value, EvalError>, usize, Vec<crate::CallId>) {
        let later = Deferred::new(host.again());
        let mut run = Run::new(Arc::new(Graph::with_operations(program, later.clone())));
        let (outcome, stops) = drive(&mut run, |_| {
            later.give();
        });
        (outcome, stops, run.overtaken())
    }

    #[test]
    fn ordered_calls_answered_later_keep_the_numbers_of_the_order_written() {
        // fn f() -> { write("a"); write("b") }, and the program's value
        // { f(); write("c"); 0 }: the line runs ahead of each, past the
        // step `f()` once `write("b")`, its value, is pending.
        let mut builder = ProgramBuilder::new();
        let write_fn = declare_write(&mut builder);
        let body = builder.begin_body(0);
        let a = write(&mut builder, write_fn, 1, "a", 10);
        let b = write(&mut builder, write_fn, 1, "b", 20);
        let entry = ordered(&mut builder, &[a], b);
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
        let called = call(&mut builder, SlotRef::local(f), &[], 50);
        let c = write(&mut builder, write_fn, 0, "c", 60);
        let zero = int(&mut builder, 0);
        let root = ordered(&mut builder, &[called, c], zero);
        let program = Arc::new(builder.finish(root));
        let (host, _) = writing(1, |_| unreachable!("only `write`"));
        let value = outcome((*program).clone(), host.clone()).unwrap();
        assert_eq!(value.to_string(), "0");
        assert_eq!(
            host.calls(),
            [r#"write("a") #0"#, r#"write("b") #1"#, r#"write("c") #2"#]
        );
        // Answered later, every call is issued before the run first stops.
        let (later, stops, overtaken) = answered_later((*program).clone(), &host);
        assert_eq!(later.unwrap().to_string(), "0");
        assert_eq!(stops, 1);
        assert!(overtaken.is_empty());
    }

    #[test]
    fn a_step_that_has_more_to_do_after_its_ordered_call_is_not_run_ahead_of() {
        // { write("a") + write("b"); write("c") }: `write("b")` is issued in
        // the first step after `write("a")` gives its result, so the line
        // waits for it there, and `write("c")` is issued last.
        let mut builder = ProgramBuilder::new();
        let write_fn = declare_write(&mut builder);
        let a = write(&mut builder, write_fn, 0, "a", 10);
        let b = write(&mut builder, write_fn, 0, "b", 20);
        let sum = builder.add(NodeKind::Arith(ArithOp::Add, NumKind::Int, a, b), place(30));
        let c = write(&mut builder, write_fn, 0, "c", 40);
        let root = ordered(&mut builder, &[sum], c);
        let program = builder.finish(root);
        let (host, _) = writing(1, |_| unreachable!("only `write`"));
        // `outcome` checks the calls answered later have the same numbers.
        let value = outcome(program.clone(), host.clone()).unwrap();
        assert_eq!(value.to_string(), "1");
        assert_eq!(
            host.calls(),
            [r#"write("a") #0"#, r#"write("b") #1"#, r#"write("c") #2"#]
        );
        let (_, stops, _) = answered_later(program, &host);
        assert_eq!(stops, 3);
    }

    /// `{ for text in texts { write(text) }; write("d"); 0 }`: a loop whose
    /// body writes each item as a step of its own block, written at 10, a
    /// step of the program's block before `write("d")`, written at 20.
    fn loop_of_writes(texts: &[&str]) -> Program {
        let mut builder = ProgramBuilder::new();
        let write_fn = declare_write(&mut builder);
        let texts: Vec<NodeId> = texts
            .iter()
            .map(|text| string(&mut builder, text))
            .collect();
        let texts = crate::operation::tests::list(&mut builder, &texts);
        let body = builder.begin_body(1);
        let text = builder.input(0);
        let text = builder.add(NodeKind::Load(SlotRef::local(text)), place(0));
        let written = call(
            &mut builder,
            SlotRef {
                up: 1,
                slot: write_fn,
            },
            &[text],
            10,
        );
        let next = int(&mut builder, 0);
        let control = ordered(&mut builder, &[written], next);
        builder.set_entry(body, control);
        builder.end_body();
        let each = builder.add(
            NodeKind::Loop(Box::new(crate::ir::LoopNode {
                iterate: crate::ir::Iterate::List { positions: false },
                iterable: Some(texts),
                pull: None,
                body,
                initial: Vec::new(),
                control,
                exits: vec![crate::ir::Exit {
                    kind: crate::ir::ExitKind::Next,
                    carried: Vec::new(),
                    value: None,
                }],
                collect: false,
                returns: false,
                keys: None,
            })),
            place(30),
        );
        let d = write(&mut builder, write_fn, 0, "d", 20);
        let zero = int(&mut builder, 0);
        let root = ordered(&mut builder, &[each, d], zero);
        builder.finish(root)
    }

    #[test]
    fn a_loop_of_ordered_calls_answered_later_keeps_the_order_written() {
        // The loop's step is not run ahead of, since the loop has more to
        // do after each iteration's call; but each iteration's call is a
        // step of the iteration's own block, which is, so every call is
        // issued, in the order written, before the run first stops.
        let (host, _) = writing(1, |_| unreachable!("only `write`"));
        let value = outcome(loop_of_writes(&["a", "b", "c"]), host.clone()).unwrap();
        assert_eq!(value.to_string(), "0");
        let calls = [
            r#"write("a") #0"#,
            r#"write("b") #1"#,
            r#"write("c") #2"#,
            r#"write("d") #3"#,
        ];
        assert_eq!(host.calls(), calls);
        let (later, stops, overtaken) = answered_later(loop_of_writes(&["a", "b", "c"]), &host);
        assert_eq!(later.unwrap().to_string(), "0");
        assert_eq!(stops, 1);
        assert!(overtaken.is_empty());
        // An iteration whose call fails later fails the run, with that
        // call's failure, and overtook the calls of the iterations after it
        // and of the block.
        let (host, ids) = writing(1, |_| unreachable!("only `write`"));
        let at_once = outcome_at_once(loop_of_writes(&["a", "bad", "c"]), &host);
        assert_eq!(host.calls(), [r#"write("a") #0"#, r#"write("bad") #1"#]);
        ids.lock().unwrap().clear();
        let (later, _, overtaken) = answered_later(loop_of_writes(&["a", "bad", "c"]), &host);
        assert_eq!(compared(&later), compared(&at_once));
        let ids = ids.lock().unwrap();
        let texts: Vec<&str> = ids.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(texts, ["a", "bad", "c", "d"]);
        assert_eq!(overtaken, [ids[2].1, ids[3].1]);
    }

    /// `try { write(first); write("b"); 5 } catch 0`, the calls written at
    /// 10 and 20.
    fn try_of_two_writes(first: &str) -> Program {
        let mut builder = ProgramBuilder::new();
        let write_fn = declare_write(&mut builder);
        let root = try_catch(
            &mut builder,
            |builder| {
                let a = write(builder, write_fn, 1, first, 10);
                let b = write(builder, write_fn, 1, "b", 20);
                let five = int(builder, 5);
                ordered(builder, &[a, b], five)
            },
            0,
        );
        builder.finish(root)
    }

    #[test]
    fn a_try_waits_for_its_ordered_calls_and_catches_one_that_fails_later() {
        let (host, ids) = writing(1, |_| unreachable!("only `write`"));
        // Answered at once, the first fails, and the second is never issued.
        let at_once = outcome_at_once(try_of_two_writes("bad"), &host);
        assert_eq!(at_once.unwrap().to_string(), "0");
        assert_eq!(host.calls(), [r#"write("bad") #0"#]);
        // Answered later, the line runs ahead of the first, and the second
        // is issued; the `try` waits for both, and catches the first's
        // failure. The second was overtaken.
        ids.lock().unwrap().clear();
        let (later, stops, overtaken) = answered_later(try_of_two_writes("bad"), &host);
        assert_eq!(later.unwrap().to_string(), "0");
        assert_eq!(stops, 1);
        let ids = ids.lock().unwrap().clone();
        assert_eq!(ids.len(), 2);
        assert_eq!(overtaken, [ids[1].1]);
        // If neither fails, the `try` gives its body's value.
        let (later, _, overtaken) = answered_later(try_of_two_writes("good"), &host);
        assert_eq!(later.unwrap().to_string(), "5");
        assert!(overtaken.is_empty());
    }

    #[test]
    fn a_step_the_block_needs_fails_once_whether_its_call_is_answered_now_or_later() {
        // { let x = write("bad"); x + 1 }, in a `try` and not: the line runs
        // ahead of `x`, then needs it; it fails there, and the `try`, or
        // the run, waiting for `x` as a step, finds the same failure.
        for caught in [false, true] {
            let mut builder = ProgramBuilder::new();
            let write_fn = declare_write(&mut builder);
            let block = |builder: &mut ProgramBuilder, up| {
                let made = write(builder, write_fn, up, "bad", 10);
                let x = builder.slot(made);
                let load = builder.add(NodeKind::Load(SlotRef::local(x)), place(0));
                let read = builder.add(NodeKind::Load(SlotRef::local(x)), place(20));
                let one = int(builder, 1);
                let sum = builder.add(
                    NodeKind::Arith(ArithOp::Add, NumKind::Int, read, one),
                    place(30),
                );
                builder.add(NodeKind::Guarded(vec![load, sum]), place(0))
            };
            let root = if caught {
                try_catch(&mut builder, |builder| block(builder, 1), 0)
            } else {
                block(&mut builder, 0)
            };
            let program = builder.finish(root);
            let (host, _) = writing(1, |_| unreachable!("only `write`"));
            let at_once = outcome_at_once(program.clone(), &host);
            let (later, _, _) = answered_later(program, &host);
            assert_eq!(compared(&later), compared(&at_once));
            if caught {
                assert_eq!(later.unwrap().to_string(), "0");
            } else {
                assert_eq!(later.unwrap_err().span, place(10));
            }
        }
    }

    #[test]
    fn a_call_issued_after_a_try_caught_a_failure_was_not_overtaken() {
        // { try { write("bad"); write("b"); 5 } catch 0; write("c"); 1 }:
        // the `try` waits for both its calls, so `write("c")` is issued
        // once it has caught the first's failure, and is performed.
        let mut builder = ProgramBuilder::new();
        let write_fn = declare_write(&mut builder);
        let tried = try_catch(
            &mut builder,
            |builder| {
                let a = write(builder, write_fn, 1, "bad", 10);
                let b = write(builder, write_fn, 1, "b", 20);
                let five = int(builder, 5);
                ordered(builder, &[a, b], five)
            },
            0,
        );
        let c = write(&mut builder, write_fn, 0, "c", 30);
        let one = int(&mut builder, 1);
        let root = ordered(&mut builder, &[tried, c], one);
        let program = builder.finish(root);
        let (host, ids) = writing(1, |_| unreachable!("only `write`"));
        let at_once = outcome_at_once(program.clone(), &host).unwrap();
        assert_eq!(at_once.to_string(), "1");
        assert_eq!(host.calls(), [r#"write("bad") #0"#, r#"write("c") #1"#]);
        ids.lock().unwrap().clear();
        let later = Deferred::new(host.again());
        let mut run = Run::new(Arc::new(Graph::with_operations(program, later.clone())));
        let (outcome, stops) = drive(&mut run, |_| {
            later.give();
        });
        assert_eq!(outcome.unwrap().to_string(), "1");
        assert_eq!(stops, 2);
        let ids = ids.lock().unwrap().clone();
        let written: Vec<&str> = ids.iter().map(|(text, _)| text.as_str()).collect();
        assert_eq!(written, ["bad", "b", "c"]);
        assert_eq!(run.overtaken(), [ids[1].1]);
    }

    /// The outcome of a run of `program` with `host`, answered at once.
    fn outcome_at_once(program: Program, host: &Arc<Host>) -> Result<Value, EvalError> {
        let host = host.clone();
        let mut run = Run::new(Arc::new(Graph::with_operations(program, host)));
        drive(&mut run, |_| panic!("answered at once")).0
    }

    #[test]
    fn a_run_fails_when_its_ordered_call_fails_after_its_value_is_given() {
        // { write("bad"); 5 }
        let build = || {
            let mut builder = ProgramBuilder::new();
            let write_fn = declare_write(&mut builder);
            let a = write(&mut builder, write_fn, 0, "bad", 10);
            let five = int(&mut builder, 5);
            let root = ordered(&mut builder, &[a], five);
            builder.finish(root)
        };
        let (host, _) = writing(1, |_| unreachable!("only `write`"));
        let at_once = outcome_at_once(build(), &host);
        let (later, stops, _) = answered_later(build(), &host);
        // It ran ahead to its value, and waited for its line's call.
        assert_eq!(stops, 1);
        assert_eq!(compared(&later), compared(&at_once));
        let error = later.unwrap_err();
        assert_eq!(error.span, place(10));
        assert_eq!(
            error.error.unwrap().to_string(),
            r#"Error::Failed{ why = "bad" }"#
        );
    }

    #[test]
    fn a_try_reached_by_a_failure_catches_its_earlier_ordered_call_failing_first() {
        // try { write("bad"); check() }, with no `catch`, so that its value
        // is the error it caught; `check` is unordered and fails too. Its
        // failure is found first when answered later, but `write("bad")` is
        // written first, so its failure is the one caught.
        let mut builder = ProgramBuilder::new();
        let write_fn = declare_write(&mut builder);
        let check = declare(
            &mut builder,
            "check",
            false,
            vec![],
            RtType::Int,
            vec![failed_type()],
        );
        let tried = builder.begin_body(0);
        let a = write(&mut builder, write_fn, 1, "bad", 10);
        let checked = call(&mut builder, SlotRef { up: 1, slot: check }, &[], 30);
        let value = ordered(&mut builder, &[a], checked);
        builder.set_entry(tried, value);
        builder.end_body();
        let root = builder.add(
            NodeKind::Try(Box::new(crate::ir::TryNode {
                body: tried,
                catch: None,
            })),
            place(0),
        );
        let program = builder.finish(root);
        let (host, _) = writing(2, |_| RawAnswer::Error(failed("later")));
        let caught = r#"Error::Failed{ why = "bad" }"#;
        let at_once = outcome_at_once(program.clone(), &host).unwrap();
        assert_eq!(at_once.to_string(), caught);
        let (later, _, _) = answered_later(program, &host);
        assert_eq!(later.unwrap().to_string(), caught);
    }

    #[test]
    fn work_cut_in_a_try_that_finishes_before_it_is_taken_up_fails_to_the_try_around_it() {
        // try {
        //     let r = try {
        //         let v = read() + 1
        //         link([early(), v, keep(v)])
        //     } catch 0
        //     r + back()[0]
        // } catch 7
        //
        // `early` and `read` are answered later, and `keep` and `back`
        // at once: `keep` keeps its argument, not computed, and `back`
        // gives it back in a list. The run waits for `early`, and begins
        // `v` on a strand of its own, which waits for `read`: `v`'s work is
        // set aside while the inner `try` runs. `early` fails, so the inner
        // `try` catches it and finishes. `back` then gives `v`, whose work
        // is taken up, and `read` fails: in the context of the inner `try`,
        // which has finished, so the outer one catches it.
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let unordered = |builder: &mut ProgramBuilder, name, params, result, throws| {
            declare(builder, name, false, params, result, throws)
        };
        let fails = || vec![failed_type()];
        let early = unordered(&mut builder, "early", vec![], RtType::Int, fails());
        let read = unordered(&mut builder, "read", vec![], RtType::Int, fails());
        let link = unordered(&mut builder, "link", vec![RtType::Any], RtType::Int, vec![]);
        let keep = unordered(&mut builder, "keep", vec![RtType::Any], RtType::Int, vec![]);
        let back = unordered(&mut builder, "back", vec![], RtType::Any, vec![]);
        let root = try_catch(
            &mut builder,
            |builder| {
                let inner = try_catch(
                    builder,
                    |builder| {
                        let read = call(builder, SlotRef { up: 2, slot: read }, &[], 10);
                        let one = int(builder, 1);
                        let sum = builder.add(
                            NodeKind::Arith(ArithOp::Add, NumKind::Int, read, one),
                            place(20),
                        );
                        let v = builder.slot(sum);
                        let early = call(builder, SlotRef { up: 2, slot: early }, &[], 30);
                        let early = builder.slot(early);
                        let v_again = builder.add(NodeKind::Load(SlotRef::local(v)), place(40));
                        let kept = call(builder, SlotRef { up: 2, slot: keep }, &[v_again], 50);
                        let kept = builder.slot(kept);
                        let items = [early, v, kept]
                            .map(|slot| crate::ir::ListSource::Slot(SlotRef::local(slot)))
                            .into();
                        let list = builder.add(
                            NodeKind::List(crate::ir::ListNode {
                                spreads: Vec::new(),
                                items,
                            }),
                            place(0),
                        );
                        call(builder, SlotRef { up: 2, slot: link }, &[list], 60)
                    },
                    0,
                );
                let r = builder.slot(inner);
                let r = builder.add(NodeKind::Load(SlotRef::local(r)), place(70));
                let given = call(builder, SlotRef { up: 1, slot: back }, &[], 80);
                let zero = int(builder, 0);
                let item = builder.add(
                    NodeKind::Index(crate::error::Sequence::List, given, zero),
                    place(90),
                );
                builder.add(
                    NodeKind::Arith(ArithOp::Add, NumKind::Int, r, item),
                    place(100),
                )
            },
            7,
        );
        let program = builder.finish(root);
        type Later = std::sync::Mutex<Vec<(String, crate::Fulfil)>>;
        let later: Arc<Later> = Arc::default();
        let kept: Arc<std::sync::Mutex<Option<crate::LazyValue>>> = Arc::default();
        let host = {
            let (later, kept) = (later.clone(), kept.clone());
            let (none, complete, lazy) = (vec![], vec![Need::Complete], vec![Need::Lazy]);
            let needs = vec![none.clone(), none.clone(), complete, lazy, none];
            Host::new(needs, move |call| {
                let name = call.operation().name.strip_prefix("test:").unwrap();
                match name {
                    "early" | "read" => {
                        let (pending, fulfil) = crate::Pending::new();
                        later.lock().unwrap().push((name.to_owned(), fulfil));
                        RawAnswer::Pending(pending)
                    }
                    "keep" => {
                        *kept.lock().unwrap() = Some(call.args()[0].clone());
                        RawAnswer::Value(Value::Int(Int::from(0)))
                    }
                    "back" => {
                        let kept = kept.lock().unwrap().clone().expect("kept first");
                        RawAnswer::Value(Value::List(crate::List::new(vec![kept.0])))
                    }
                    _ => RawAnswer::Value(Value::Int(Int::from(1))),
                }
            })
        };
        let fail = |name: &str| {
            let mut later = later.lock().unwrap();
            let at = later.iter().position(|(called, _)| called == name).unwrap();
            let (_, fulfil) = later.remove(at);
            fulfil.error(failed(name));
        };
        let graph = Arc::new(Graph::with_operations(program, host.clone()));
        let mut run = Run::new(graph);
        // It waits for `early`, and, on a strand of its own, `read`.
        let RunStop::Waiting(demands) = run.step() else {
            panic!("the run waits for `early` and `read`");
        };
        assert_eq!(demands.len(), 2);
        assert_eq!(host.calls(), ["early()", "read()", "keep(_)"]);
        fail("early");
        // The inner `try` catches `early`'s failure, and finishes; `back`
        // gives `v`, whose work waits for `read`.
        let RunStop::Waiting(demands) = run.step() else {
            panic!("the run waits for `read`");
        };
        assert_eq!(demands.len(), 1);
        assert_eq!(host.calls(), ["early()", "read()", "keep(_)", "back()"]);
        fail("read");
        let RunStop::Finished(outcome) = run.step() else {
            panic!("the run finishes");
        };
        assert_eq!(outcome.unwrap().to_string(), "7");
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
