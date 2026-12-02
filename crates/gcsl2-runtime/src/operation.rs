//! Calls a program makes to its host.
//!
//! An `extern fn` is a function whose body's entry is a
//! [`NodeKind::Operation`]: a call of it starts a run of that body, which
//! issues the operation to the host, through the [`Issue`] its graph was
//! made with. The host answers at once, on the thread running the strand
//! that issued it. See `docs/design/effects-and-requests.md`, section 3,
//! "Operations".
//!
//! # Issuing a call
//!
//! The inputs of the call are lazy values. The host says, for each
//! parameter of each operation, how far its argument must be computed
//! before the call is issued ([`Need`]), and the strand computes those
//! first, in order. What the host does not ask for is passed to it not
//! computed.
//!
//! - **An unordered call** is issued when its result is first needed, and
//!   two identical calls are one piece of work. Until a value's identity is
//!   built (step 11 of the plan), two calls are identical when they are of
//!   one operation and each of their arguments is the same lazy value, or,
//!   if the host asks for it computed in full, has the same contents,
//!   encoded strictly: an integer is not a float, and fields keep their
//!   order. An argument that holds a callable or a type is never the same
//!   as another by its contents. So two calls are sometimes issued where
//!   identity would find one, but never one where there are two.
//! - **An ordered call** is never shared, and is numbered on its main line:
//!   the request running it.
//!
//! The answer of a call is a lazy value of its own, which every identical
//! call shares.
//!
//! # The answer
//!
//! A value answered must be of the operation's declared result type, and
//! an error must be one it declares that it throws. Each is tested as a
//! value is tested against a type, computing what the test needs of it. A
//! host that answers otherwise has broken the declaration: an abort, which
//! names the operation, and which no `catch` sees.
//!
//! An error fails each call where it is written, in that call's context,
//! with the call's place as its one step. So two identical calls in two
//! `try`s are each caught by their own, though the host was asked once:
//! the answer records the error without failing in its own context, and
//! each call that needs it throws it there.
//!
//! [`NodeKind::Operation`]: crate::ir::NodeKind::Operation

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gcsl2_diagnostics::Span;

use crate::error::TraceStep;
use crate::ir::{OpId, Operation};
use crate::key::Key;
use crate::lazy::Lazy;
use crate::value::{MarkId, Value};

/// What answers a program's operations: the host, as the runtime sees it.
pub trait Issue: Send + Sync {
    /// How far each of `op`'s arguments must be computed before a call of
    /// it is issued: one for each of its parameters, in order. Asked once
    /// for each operation, when a graph is made.
    fn needs(&self, op: OpId) -> Vec<Need>;

    /// Answers `call` at once. Called on the thread running the strand that
    /// issued it.
    fn issue(&self, call: &RawCall<'_>) -> RawAnswer;
}

/// How far an argument is computed before its call is issued.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Need {
    /// Not at all: the host is given it as it is.
    Lazy,
    /// Its own value, not its parts.
    Look,
    /// In full, with every part of it.
    Complete,
}

/// A host's answer to a call.
#[derive(Debug)]
pub enum RawAnswer {
    /// The call's result.
    Value(Value),
    /// A member of `Error`, which the call throws.
    Error(Value),
}

/// A call of an operation, as it is issued to the host.
pub struct RawCall<'c> {
    pub(crate) op: OpId,
    pub(crate) operation: &'c Operation,
    pub(crate) args: &'c [LazyValue],
    pub(crate) order: Option<Order>,
    pub(crate) place: Span,
    /// What needed it, found from the strand that issued it when asked.
    pub(crate) chain: &'c dyn Fn() -> Vec<TraceStep>,
}

impl RawCall<'_> {
    /// The operation, in its program's table.
    pub fn op(&self) -> OpId {
        self.op
    }

    /// The operation's declaration.
    pub fn operation(&self) -> &Operation {
        self.operation
    }

    /// Its arguments, in the order of the operation's parameters, each
    /// computed as far as [`Issue::needs`] asked.
    pub fn args(&self) -> &[LazyValue] {
        self.args
    }

    /// Its main line and its number on it, if it is ordered.
    pub fn order(&self) -> Option<Order> {
        self.order
    }

    /// Where the call is written.
    pub fn place(&self) -> Span {
        self.place
    }

    /// What needed the call, innermost first: the same steps a failure of
    /// the call would have in its trace.
    pub fn chain(&self) -> Vec<TraceStep> {
        (self.chain)()
    }
}

/// A value of a graph that may not be computed yet.
#[derive(Clone)]
pub struct LazyValue(pub(crate) Lazy);

impl LazyValue {
    /// Its value, if it has been computed.
    pub fn value(&self) -> Option<Value> {
        self.0.value()
    }
}

impl fmt::Debug for LazyValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Where an ordered call is on its main line.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Order {
    /// The main line.
    pub line: LineId,
    /// Its number on the line, from zero, in the order the calls are
    /// issued.
    pub number: u64,
}

/// Identifies a main line: a sequence of ordered calls.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct LineId(u64);

/// A main line, which numbers the ordered calls issued on it.
#[derive(Debug)]
pub(crate) struct Line {
    id: LineId,
    next: AtomicU64,
}

impl Line {
    /// A line no other has been or will be, on which nothing is issued yet.
    pub(crate) fn new() -> Arc<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Arc::new(Self {
            id: LineId(NEXT.fetch_add(1, Ordering::Relaxed)),
            next: AtomicU64::new(0),
        })
    }

    /// The place of the next call issued on it.
    pub(crate) fn next(&self) -> Order {
        Order {
            line: self.id,
            number: self.next.fetch_add(1, Ordering::Relaxed),
        }
    }
}

/// What makes two unordered calls one: see the module's documentation.
#[derive(PartialEq, Eq, Hash)]
pub(crate) struct CallKey {
    op: OpId,
    args: Box<[ArgKey]>,
}

#[derive(PartialEq, Eq, Hash)]
enum ArgKey {
    /// The contents of an argument computed in full.
    Contents(Box<[u8]>),
    /// The lazy value itself, by its address, which the table of calls
    /// keeps alive so that no other value can be given it.
    Same(usize),
}

impl CallKey {
    /// The key of a call of `op` with `args`, which `needs` says how far
    /// were computed.
    pub(crate) fn new(op: OpId, args: &[LazyValue], needs: &[Need]) -> Self {
        let args = args
            .iter()
            .zip(needs)
            .map(|(arg, need)| {
                let contents = match need {
                    Need::Complete => arg.0.computed().and_then(contents),
                    Need::Lazy | Need::Look => None,
                };
                match contents {
                    Some(bytes) => ArgKey::Contents(bytes.into()),
                    None => ArgKey::Same(arg.0.address()),
                }
            })
            .collect();
        Self { op, args }
    }
}

/// The strict encoding of `value`, computed in full: two values with the
/// same encoding are the same, as a host sees them. `None` if it holds a
/// callable or a type, or a part that is not computed.
fn contents(value: &Value) -> Option<Vec<u8>> {
    /// What is left to encode, last first.
    enum Work<'v> {
        Value(&'v Value),
        /// A field's key, with its tag.
        Key(u8, &'v [u8]),
    }
    let mut out = Vec::new();
    let mut work = vec![Work::Value(value)];
    let text = |out: &mut Vec<u8>, tag: u8, bytes: &[u8]| {
        out.push(tag);
        out.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        out.extend_from_slice(bytes);
    };
    let mark = |out: &mut Vec<u8>, id: &MarkId| match id {
        MarkId::Distinct(number) => {
            out.push(b'd');
            out.extend_from_slice(&number.to_le_bytes());
        }
        MarkId::Member { family, name } => {
            out.push(b'e');
            out.extend_from_slice(&family.to_le_bytes());
            text(out, b's', name.as_bytes());
        }
    };
    while let Some(item) = work.pop() {
        let value = match item {
            Work::Key(tag, bytes) => {
                text(&mut out, tag, bytes);
                continue;
            }
            Work::Value(value) => value,
        };
        match value {
            Value::Int(int) => text(&mut out, b'i', int.to_string().as_bytes()),
            Value::Float(float) => {
                out.push(b'f');
                out.extend_from_slice(&float.get().to_bits().to_le_bytes());
            }
            Value::Bool(value) => out.extend_from_slice(&[b'b', u8::from(*value)]),
            Value::None => out.push(b'n'),
            Value::String(string) => text(&mut out, b's', string.as_bytes()),
            Value::Range(range) => {
                out.push(b'r');
                for end in [&range.start, &range.end] {
                    match end {
                        Some(int) => text(&mut out, b'i', int.to_string().as_bytes()),
                        None => out.push(b'n'),
                    }
                }
                out.push(u8::from(range.inclusive));
            }
            Value::List(list) => {
                text(&mut out, b'l', &(list.len() as u64).to_le_bytes());
                for item in list.items().iter().rev() {
                    work.push(Work::Value(item.computed()?));
                }
            }
            Value::Object(object) => {
                text(
                    &mut out,
                    b'o',
                    &(object.fields().len() as u64).to_le_bytes(),
                );
                let names = object.shape().fields();
                for (name, field) in names.iter().zip(object.fields()).rev() {
                    work.push(Work::Value(field.computed()?));
                    match &name.key {
                        Key::Name(name) => work.push(Work::Key(b'k', name.as_bytes())),
                        Key::Value { encoded, .. } => work.push(Work::Key(b'v', encoded)),
                        Key::Extern(_) => return None,
                    }
                }
            }
            Value::Marked(marked) => {
                mark(&mut out, &marked.mark.id);
                work.push(Work::Value(&marked.value));
            }
            Value::Extern(host) => {
                mark(&mut out, &host.mark().id);
                text(&mut out, b'x', host.identity().as_bytes());
            }
            Value::Function(_) | Value::Type(_) => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::Mutex;

    use gcsl2_diagnostics::{SourceMap, TextRange, TextSize};

    use super::*;
    use crate::error::{ErrorKind, EvalError};
    use crate::graph::Graph;
    use crate::int::Int;
    use crate::ir::{NodeId, NodeKind, Program, ProgramBuilder, SlotRef, TryNode};
    use crate::run::{Run, RunStop};
    use crate::types::{RtImplicit, RtType};

    /// The place `at` in a file of the tests.
    pub(crate) fn place(at: u32) -> Span {
        thread_local! {
            static FILE: gcsl2_diagnostics::FileId =
                SourceMap::new().add("test", " ".repeat(1_000).as_str());
        }
        Span::new(
            FILE.with(|file| *file),
            TextRange::at(TextSize::new(at), TextSize::new(1)),
        )
    }

    pub(crate) fn int(builder: &mut ProgramBuilder, value: i64) -> NodeId {
        builder.add(NodeKind::Const(Value::Int(Int::from(value))), place(0))
    }

    pub(crate) fn string(builder: &mut ProgramBuilder, text: &str) -> NodeId {
        builder.add(NodeKind::Const(Value::String(text.into())), place(0))
    }

    /// The number of the enum `Error` in the tests' programs.
    pub(crate) const ERROR: u64 = 7;

    /// The type of `Error::Failed`, with any payload.
    pub(crate) fn failed_type() -> RtType {
        RtType::Implicit(Arc::new(RtImplicit {
            family: 0,
            mark: MarkId::Member {
                family: ERROR,
                name: "Failed".into(),
            },
            name: "Error::Failed".into(),
            payload: RtType::Any,
        }))
    }

    /// An `Error::Failed` saying `why`.
    pub(crate) fn failed(why: &str) -> Value {
        crate::error::error_member(ERROR, "Failed", vec![("why", Value::String(why.into()))])
    }

    /// Declares an operation, `test:NAME`, and an `extern fn` of it in the
    /// body being built, whose slot it returns.
    pub(crate) fn declare(
        builder: &mut ProgramBuilder,
        name: &str,
        ordered: bool,
        params: Vec<RtType>,
        result: RtType,
        throws: Vec<RtType>,
    ) -> crate::ir::Slot {
        let inputs = params.len();
        let op = builder.add_operation(Operation {
            name: format!("test:{name}").into(),
            ordered,
            params,
            result,
            throws,
        });
        let body = builder.begin_body(inputs);
        let inputs = (0..inputs)
            .map(|index| SlotRef::local(builder.input(index)))
            .collect();
        let entry = builder.add(NodeKind::Operation { op, inputs }, place(0));
        builder.set_entry(body, entry);
        builder.end_body();
        let closure = builder.add(
            NodeKind::Closure {
                body,
                up: 0,
                name: name.into(),
                this: None,
            },
            place(0),
        );
        builder.slot(closure)
    }

    /// A call of the function in `callee`, with `args`, written at `at`.
    pub(crate) fn call(
        builder: &mut ProgramBuilder,
        callee: SlotRef,
        args: &[NodeId],
        at: u32,
    ) -> NodeId {
        let args = args
            .iter()
            .map(|arg| Some(SlotRef::local(builder.slot(*arg))))
            .collect();
        let callee = builder.add(NodeKind::Load(callee), place(at));
        builder.add(NodeKind::Call { callee, args }, place(at))
    }

    /// `try BODY catch CAUGHT`, where `body` builds the body in a body of
    /// its own, whose code reads the slots around it one level further
    /// out.
    pub(crate) fn try_catch(
        builder: &mut ProgramBuilder,
        body: impl FnOnce(&mut ProgramBuilder) -> NodeId,
        caught: i64,
    ) -> NodeId {
        let tried = builder.begin_body(0);
        let value = body(builder);
        builder.set_entry(tried, value);
        builder.end_body();
        let catch = builder.begin_body(1);
        let value = int(builder, caught);
        builder.set_entry(catch, value);
        builder.end_body();
        builder.add(
            NodeKind::Try(Box::new(TryNode {
                body: tried,
                catch: Some(catch),
            })),
            place(0),
        )
    }

    /// A list of `items`.
    pub(crate) fn list(builder: &mut ProgramBuilder, items: &[NodeId]) -> NodeId {
        let items = items
            .iter()
            .map(|item| crate::ir::ListSource::Slot(SlotRef::local(builder.slot(*item))))
            .collect();
        builder.add(
            NodeKind::List(crate::ir::ListNode {
                spreads: Vec::new(),
                items,
            }),
            place(0),
        )
    }

    type Answer = dyn Fn(&RawCall<'_>) -> RawAnswer + Send + Sync;

    /// A host that answers with `answer`, and records each call.
    pub(crate) struct Host {
        needs: Vec<Vec<Need>>,
        answer: Box<Answer>,
        calls: Mutex<Vec<String>>,
    }

    impl Host {
        /// A host whose operations need their arguments as `needs` says,
        /// each operation's in turn, and that answers with `answer`.
        pub(crate) fn new(
            needs: Vec<Vec<Need>>,
            answer: impl Fn(&RawCall<'_>) -> RawAnswer + Send + Sync + 'static,
        ) -> Arc<Self> {
            Arc::new(Self {
                needs,
                answer: Box::new(answer),
                calls: Mutex::new(Vec::new()),
            })
        }

        /// The calls issued, as `name(args)`, with `#n` for an ordered
        /// call's number, and `_` for an argument not computed.
        pub(crate) fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
    }

    impl Issue for Host {
        fn needs(&self, op: OpId) -> Vec<Need> {
            self.needs[op.index()].clone()
        }

        fn issue(&self, call: &RawCall<'_>) -> RawAnswer {
            let args: Vec<String> = call
                .args()
                .iter()
                .map(|arg| {
                    arg.value()
                        .map_or_else(|| "_".to_owned(), |v| v.to_string())
                })
                .collect();
            let name = call.operation().name.strip_prefix("test:").unwrap();
            let order = call
                .order()
                .map_or_else(String::new, |order| format!(" #{}", order.number));
            self.calls
                .lock()
                .unwrap()
                .push(format!("{name}({}){order}", args.join(", ")));
            (self.answer)(call)
        }
    }

    /// The outcome of a run of `program` with `host`: its value, or its
    /// failure's kind.
    pub(crate) fn outcome(program: Program, host: Arc<Host>) -> Result<Value, EvalError> {
        let graph = Arc::new(Graph::with_operations(program, host));
        let RunStop::Finished(outcome) = Run::new(graph).step();
        outcome
    }

    fn shown(outcome: Result<Value, EvalError>) -> String {
        match outcome {
            Ok(value) => value.to_string(),
            Err(error) => error.to_diagnostic().message,
        }
    }

    #[test]
    fn an_operation_is_answered_with_a_value() {
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let root = call(&mut builder, SlotRef::local(read), &[], 10);
        let program = builder.finish(root);
        let host = Host::new(vec![vec![]], |_| RawAnswer::Value(Value::Int(Int::from(7))));
        assert_eq!(shown(outcome(program, host.clone())), "7");
        assert_eq!(host.calls(), ["read()"]);
    }

    #[test]
    fn an_operation_no_host_performs_aborts() {
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let root = call(&mut builder, SlotRef::local(read), &[], 10);
        let error = crate::evaluate(builder.finish(root)).unwrap_err();
        assert!(matches!(error.kind, ErrorKind::NoHost { .. }));
        assert!(error.is_abort());
        assert_eq!(error.span, place(10));
        assert_eq!(
            error.to_diagnostic().message,
            "no host performs `test:read`"
        );
    }

    /// A program whose value is `try fail("x") catch 0`, where `fail`
    /// throws what `throws` says, and a host that answers it with an
    /// `Error::Failed`.
    fn failing(throws: Vec<RtType>) -> (Program, Arc<Host>) {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let fail = declare(
            &mut builder,
            "fail",
            false,
            vec![RtType::String],
            RtType::Int,
            throws,
        );
        let root = try_catch(
            &mut builder,
            |builder| {
                let x = string(builder, "x");
                call(builder, SlotRef { up: 1, slot: fail }, &[x], 10)
            },
            0,
        );
        let host = Host::new(vec![vec![Need::Complete]], |_| {
            RawAnswer::Error(failed("it failed"))
        });
        (builder.finish(root), host)
    }

    #[test]
    fn an_error_the_host_answers_is_caught_by_a_try() {
        let (program, host) = failing(vec![failed_type()]);
        assert_eq!(shown(outcome(program, host.clone())), "0");
        assert_eq!(host.calls(), [r#"fail("x")"#]);
    }

    #[test]
    fn an_error_the_host_answers_fails_where_the_call_is_written() {
        let mut builder = ProgramBuilder::new();
        builder.set_error_family(ERROR);
        let fail = declare(
            &mut builder,
            "fail",
            false,
            vec![],
            RtType::Int,
            vec![failed_type()],
        );
        // `let x = fail()`, written at 10, read at 20.
        let made = call(&mut builder, SlotRef::local(fail), &[], 10);
        let x = builder.slot(made);
        let root = builder.add(NodeKind::Load(SlotRef::local(x)), place(20));
        let host = Host::new(vec![vec![]], |_| RawAnswer::Error(failed("it failed")));
        let error = outcome(builder.finish(root), host).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Thrown);
        assert_eq!(error.span, place(10));
        assert_eq!(error.trace, [crate::TraceStep::Value(place(20))]);
        assert_eq!(
            error.error.unwrap().to_string(),
            r#"Error::Failed{ why = "it failed" }"#
        );
    }

    #[test]
    fn an_error_the_operation_does_not_throw_aborts_past_a_try() {
        let (program, host) = failing(vec![]);
        let error = outcome(program, host).unwrap_err();
        assert!(error.is_abort());
        assert_eq!(error.span, place(10));
        let diagnostic = error.to_diagnostic();
        assert_eq!(
            diagnostic.message,
            "the host broke the declaration of `test:fail`"
        );
        assert_eq!(
            diagnostic.primary.message,
            r#"this call was answered with the error `Error::Failed{ why = "it failed" }`, but `test:fail` throws nothing"#
        );
    }

    #[test]
    fn a_value_not_of_the_declared_type_aborts() {
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let root = try_catch(
            &mut builder,
            |builder| call(builder, SlotRef { up: 1, slot: read }, &[], 10),
            0,
        );
        let host = Host::new(vec![vec![]], |_| {
            RawAnswer::Value(Value::String("x".into()))
        });
        let error = outcome(builder.finish(root), host).unwrap_err();
        assert!(error.is_abort());
        assert_eq!(
            error.to_diagnostic().primary.message,
            r#"this call was answered with `"x"`, which is not of the type `Int`"#
        );
    }

    /// A program whose value is a list of calls of the unordered `f`, one
    /// for each argument `args` makes, with a host that answers each with
    /// its argument's debug form.
    fn calls_of_f(need: Need, args: impl FnOnce(&mut ProgramBuilder) -> Vec<NodeId>) -> Arc<Host> {
        let mut builder = ProgramBuilder::new();
        let f = declare(
            &mut builder,
            "f",
            false,
            vec![RtType::Any],
            RtType::String,
            vec![],
        );
        let args = args(&mut builder);
        let calls: Vec<NodeId> = args
            .iter()
            .enumerate()
            .map(|(at, arg)| call(&mut builder, SlotRef::local(f), &[*arg], 10 + at as u32))
            .collect();
        let root = list(&mut builder, &calls);
        let host = Host::new(vec![vec![need]], |call| {
            let shown = call.args()[0]
                .value()
                .map_or("?".to_owned(), |v| v.to_string());
            RawAnswer::Value(Value::String(shown.into()))
        });
        outcome(builder.finish(root), host.clone()).unwrap();
        host
    }

    #[test]
    fn identical_unordered_calls_are_issued_once() {
        let host = calls_of_f(Need::Complete, |builder| {
            let a = string(builder, "a");
            let b = string(builder, "b");
            let a_again = string(builder, "a");
            let lists = [1, 2, 1].map(|n| {
                let item = int(builder, n);
                list(builder, &[item])
            });
            vec![a, b, a_again, lists[0], lists[1], lists[2]]
        });
        assert_eq!(host.calls(), [r#"f("a")"#, r#"f("b")"#, "f([1])", "f([2])"]);
    }

    #[test]
    fn an_int_and_a_float_that_are_equal_are_two_calls() {
        let host = calls_of_f(Need::Complete, |builder| {
            let one = int(builder, 1);
            let float = builder.add(
                NodeKind::Const(Value::Float(crate::Float::new(1.0).unwrap())),
                place(0),
            );
            vec![one, float]
        });
        assert_eq!(host.calls(), ["f(1)", "f(1.0)"]);
    }

    #[test]
    fn arguments_not_computed_are_one_call_only_when_they_are_one_value() {
        let mut builder = ProgramBuilder::new();
        let f = declare(
            &mut builder,
            "f",
            false,
            vec![RtType::Any],
            RtType::String,
            vec![],
        );
        let a = string(&mut builder, "a");
        let a = builder.slot(a);
        let a_again = string(&mut builder, "a");
        let a_again = builder.slot(a_again);
        let calls: Vec<NodeId> = [a, a, a_again]
            .iter()
            .enumerate()
            .map(|(at, arg)| {
                let callee = builder.add(NodeKind::Load(SlotRef::local(f)), place(0));
                builder.add(
                    NodeKind::Call {
                        callee,
                        args: vec![Some(SlotRef::local(*arg))],
                    },
                    place(10 + at as u32),
                )
            })
            .collect();
        let root = list(&mut builder, &calls);
        let host = Host::new(vec![vec![Need::Lazy]], |_| {
            RawAnswer::Value(Value::String("".into()))
        });
        outcome(builder.finish(root), host.clone()).unwrap();
        assert_eq!(host.calls(), ["f(_)", "f(_)"]);
    }

    #[test]
    fn a_host_is_given_its_arguments_as_far_as_it_needs_them() {
        // `g([1 + 1], [1 + 1], [1 + 1])`, needing the first not at all, the
        // second one level and the third in full.
        let mut builder = ProgramBuilder::new();
        let g = declare(
            &mut builder,
            "g",
            false,
            vec![RtType::Any; 3],
            RtType::String,
            vec![],
        );
        let args: Vec<NodeId> = (0..3)
            .map(|_| {
                let one = int(&mut builder, 1);
                let other = int(&mut builder, 1);
                let sum = builder.add(
                    NodeKind::Arith(crate::ir::ArithOp::Add, crate::ir::NumKind::Int, one, other),
                    place(0),
                );
                list(&mut builder, &[sum])
            })
            .collect();
        let root = call(&mut builder, SlotRef::local(g), &args, 10);
        let host = Host::new(vec![vec![Need::Lazy, Need::Look, Need::Complete]], |call| {
            let shown: Vec<String> = call
                .args()
                .iter()
                .map(|arg| match arg.value() {
                    None => "not computed".to_owned(),
                    Some(Value::List(list)) => match list.get(0) {
                        None => "a list of an item not computed".to_owned(),
                        Some(item) => format!("a list of {item}"),
                    },
                    Some(other) => other.to_string(),
                })
                .collect();
            RawAnswer::Value(Value::String(shown.join("; ").into()))
        });
        assert_eq!(
            shown(outcome(builder.finish(root), host)),
            r#""not computed; a list of an item not computed; a list of 2""#
        );
    }

    #[test]
    fn identical_calls_in_two_tries_are_each_caught_by_their_own() {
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
        let tries: Vec<NodeId> = [1, 2]
            .map(|caught| {
                try_catch(
                    &mut builder,
                    |builder| {
                        let x = string(builder, "x");
                        call(builder, SlotRef { up: 1, slot: fail }, &[x], 10)
                    },
                    caught,
                )
            })
            .into();
        let root = list(&mut builder, &tries);
        let host = Host::new(vec![vec![Need::Complete]], |_| {
            RawAnswer::Error(failed("it failed"))
        });
        assert_eq!(shown(outcome(builder.finish(root), host.clone())), "[1, 2]");
        assert_eq!(host.calls(), [r#"fail("x")"#]);
    }

    #[test]
    fn an_unordered_call_never_needed_is_never_issued() {
        // `let unused = read()`, and the program's value `1`.
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let unused = call(&mut builder, SlotRef::local(read), &[], 10);
        builder.slot(unused);
        let root = int(&mut builder, 1);
        let host = Host::new(vec![vec![]], |_| RawAnswer::Value(Value::Int(Int::from(7))));
        assert_eq!(shown(outcome(builder.finish(root), host.clone())), "1");
        assert!(host.calls().is_empty());
    }

    #[test]
    fn a_call_says_what_needed_it() {
        // `let x = read()`, written at 10, and the program's value `x + 1`,
        // reading `x` at 20.
        let mut builder = ProgramBuilder::new();
        let read = declare(&mut builder, "read", false, vec![], RtType::Int, vec![]);
        let made = call(&mut builder, SlotRef::local(read), &[], 10);
        let x = builder.slot(made);
        let load = builder.add(NodeKind::Load(SlotRef::local(x)), place(20));
        let one = int(&mut builder, 1);
        let root = builder.add(
            NodeKind::Arith(crate::ir::ArithOp::Add, crate::ir::NumKind::Int, load, one),
            place(30),
        );
        let seen = Arc::new(Mutex::new(None));
        let saw = seen.clone();
        let host = Host::new(vec![vec![]], move |call| {
            *saw.lock().unwrap() = Some((call.place(), call.chain()));
            RawAnswer::Value(Value::Int(Int::from(1)))
        });
        assert_eq!(shown(outcome(builder.finish(root), host)), "2");
        let (at, chain) = seen.lock().unwrap().take().unwrap();
        assert_eq!(at, place(10));
        assert_eq!(chain, [crate::TraceStep::Value(place(20))]);
    }
}
