//! The two directions of a host call. A host can invoke a callable from
//! the program. The program can issue an operation, then validate its
//! answer either immediately or after the host settles a pending result.
//! The tasks remain on the strand so cutting and resuming preserves their
//! obligation to check the same answer in the same context.

use std::sync::{Arc, Weak};

use gcsl2_diagnostics::Span;

use super::testing::Goal;
use super::{HostCall, Machine, Task, TypeTesting, boolean, chain, coerce, record, thrown};
use crate::error::{ErrorKind, EvalError, TraceStep};
use crate::graph::Calling;
use crate::ir::{NodeId, NodeKind, OpId};
use crate::lazy::Lazy;
use crate::operation::{
    CallId, CallKey, Given, LazyValue, Line, Pending, RawAnswer, RawCall, RawDemand, Settle,
};
use crate::types::RtType;
use crate::value::{List, Marked, Value};

/// How many characters of a host's answer an abort for a broken
/// declaration shows.
const MAX_ANSWER_SHOWN: usize = 200;

fn host_call_error(place: Span, detail: &str) -> EvalError {
    EvalError::new(ErrorKind::HostCall(detail.into()), place)
}

pub(super) fn erased_callback(place: Span) -> EvalError {
    host_call_error(
        place,
        "the host needs a concrete callback signature. Keep the declared type or wrap the generic function in a typed lambda",
    )
}

impl Machine<'_> {
    pub(super) fn start_host_call(&mut self, call: HostCall) -> Result<(), EvalError> {
        if !boolean(self.pop()) {
            return Err(host_call_error(
                call.place,
                "an argument does not fit its parameter",
            ));
        }
        self.start_call(&call.function, call.inputs.into(), call.place)
    }

    pub(super) fn call_from_host(
        &mut self,
        args: Box<[(Lazy, RtType)]>,
        instance: Option<Arc<crate::types::RtCallable>>,
        place: Span,
    ) -> Result<(), EvalError> {
        let Value::Function(function) = self.pop().plain() else {
            return Err(host_call_error(place, "expected a callable"));
        };
        let body = self.program.body(function.body());
        let Some(shape) = body.shape() else {
            return Err(host_call_error(place, "this callable needs a signature"));
        };
        if body.is_stateful() {
            return Err(host_call_error(
                place,
                "this callable needs its caller's bindings",
            ));
        }
        let rest = shape.params.last().is_some_and(|param| param.rest);
        let fixed = shape.params.len() - usize::from(rest);
        if (!rest && args.len() > fixed)
            || shape
                .params
                .iter()
                .take(fixed)
                .skip(args.len())
                .any(|param| !param.default)
            // A generic instance can require an argument whose default
            // does not fit this instance (a document's target type).
            || instance.as_ref().is_some_and(|instance| {
                instance.shape.params.iter().skip(args.len()).any(|param| !param.default && !param.rest)
            })
        {
            return Err(host_call_error(
                place,
                "the number of arguments does not fit the callable",
            ));
        }
        let mut inputs = Vec::with_capacity(body.input_count());
        if body.is_method() {
            // A directory's function named directly, including one a
            // host discovers by kind, reads its own fields by default.
            // A method with no such default still needs a receiver.
            let receiver = function.this().cloned();
            if receiver.is_none() && body.default_for(0).is_none() {
                return Err(host_call_error(place, "the method needs a receiver"));
            }
            inputs.push(receiver);
        }
        let mut goals = Vec::new();
        let mut tail = Vec::new();
        for (index, (value, ty)) in args.into_iter().enumerate() {
            let param = index.min(fixed);
            let expected = if body.needs_instance() {
                let Some(expected) = instance.as_ref().and_then(|sig| sig.params.get(param)) else {
                    return Err(erased_callback(place));
                };
                expected
            } else if let Some(expected) = body.host_params().get(param) {
                expected
            } else {
                return Err(host_call_error(place, "this callable needs a signature"));
            };
            let mut conversion = body.host_coercions().get(param).cloned().flatten();
            if !self.program.type_fits(&ty, expected) {
                // A definition whose parameter was T did not know an
                // instance would take Float. Other dynamic arguments
                // must already fit wherever the definition supplied no
                // conversion for an integer inside them.
                let mut allow_ints = !body.needs_instance()
                    || body
                        .host_params()
                        .get(param)
                        .is_some_and(|given| self.program.same_type(given, expected));
                if !allow_ints && self.program.same_type(expected, &RtType::Float) {
                    conversion = Some(Arc::new(crate::ir::Coercion::Float));
                    allow_ints = true;
                }
                goals.push(Goal::Argument(value.clone(), expected.clone(), allow_ints));
            }
            // Converted as a call written in GCSL converts it, once the
            // test has found that it fits.
            let value = match conversion {
                Some(coercion) => coerce(self.program, value, &coercion, place, &self.context),
                None => value,
            };
            if index < fixed {
                inputs.push(Some(value));
            } else {
                tail.push(value);
            }
        }
        inputs.resize(fixed + usize::from(body.is_method()), None);
        if rest {
            inputs.push(Some(Lazy::done(Value::List(List::new(tail)))));
        }
        let ordinary_inputs = inputs.len();
        for param in &shape.params {
            if param.call_only {
                inputs.push(Some(Lazy::done(Value::object(std::iter::empty::<(
                    &str,
                    Value,
                )>()))));
            }
        }
        if inputs.len() != body.input_count() {
            return Err(host_call_error(
                place,
                "the arguments do not supply the callable's inputs",
            ));
        }
        if inputs.len() > ordinary_inputs {
            // Like a call written in GCSL, a host call gets field zero.
            // The other fields are states for call-only parameters, and
            // a host has no GCSL bindings to update from them.
            self.tasks.push(Task::GetField(0));
        }
        goals.reverse();
        self.tasks.push(Task::StartHostCall(Box::new(HostCall {
            function,
            inputs,
            place,
        })));
        self.test_type(Box::new(TypeTesting::arguments(goals, place)));
        Ok(())
    }

    /// Issues the call of operation node `id`, written at `place`, whose
    /// arguments are computed as far as its host needs them, and pushes
    /// its answer: the answer of an identical unordered call if one was
    /// made, which is not issued again. See [`crate::operation`].
    pub(super) fn issue(&mut self, id: NodeId, place: Span) {
        let program = self.program;
        let NodeKind::Operation { op, inputs } = &self.code().node(id).kind else {
            unreachable!("only an operation is issued");
        };
        let env = self.env();
        let args: Box<[LazyValue]> = inputs
            .iter()
            .map(|slot| LazyValue(env.slot(program, *slot).clone()))
            .collect();
        let operation = program.operation(*op);
        let fails = !operation.throws.is_empty();
        let answer = if operation.ordered || self.graph.issuer().is_none() {
            Lazy::operation(*op, args, place, fails)
        } else {
            let key = CallKey {
                op: *op,
                args: args
                    .iter()
                    .zip(self.graph.needs(*op))
                    .map(|(arg, need)| {
                        self.graph
                            .identities
                            .of(&arg.0, *need)
                            .expect("each argument was prepared")
                    })
                    .collect(),
            };
            self.graph
                .unordered(key, || Lazy::operation(*op, args, place, fails))
        };
        self.force_at(&answer, Some(place));
    }

    /// Issues a call of `op` with `args`, written at `place`, whose answer
    /// is being computed, and tests what the host answers against the
    /// operation's declaration.
    pub(super) fn perform(&mut self, op: OpId, args: &[LazyValue], place: Span) {
        let operation = self.program.operation(op);
        let Some(issue) = self.graph.issuer() else {
            let kind = ErrorKind::NoHost {
                operation: operation.name.clone(),
            };
            self.tasks
                .push(Task::Fail(Box::new(EvalError::new(kind, place))));
            return;
        };
        if self.profile.is_some() {
            self.observe(place, crate::EvaluationEvent::HostCall, None);
        }
        let call = CallId::new();
        let line = self.order_line().clone();
        let order = operation.ordered.then(|| line.next(call));
        // While the callback answers, a run that needs what this one is
        // computing reports the call rather than waiting for the host.
        let returned = Arc::new(Settle::new());
        let calling = Calling {
            call,
            place,
            settle: returned.clone(),
        };
        self.graph.calling(self.run, Some(calling));
        let (tasks, below) = (&self.tasks, &self.below);
        let (answer, handle_type) = issue.issue_typed(&RawCall {
            id: call,
            op,
            operation,
            args,
            order,
            place,
            chain: &|| chain(tasks, below, place),
        });
        self.graph.calling(self.run, None);
        returned.settle(None);
        let answer = match answer {
            RawAnswer::Value(value) => Given::Value(value),
            RawAnswer::Handle(value) => {
                self.test_handle_answer(op, place, &value.0, handle_type);
                return;
            }
            RawAnswer::Error(error) => Given::Error(error),
            RawAnswer::Failure(failure) => Given::Failure(failure),
            // Received as the next task. If it is not given yet, the
            // answer's work waits for it: the strand stops, and is cut, so
            // that the work is kept in the answer; or, if the call is
            // ordered, it can run ahead of it.
            RawAnswer::Pending(pending) => {
                if let Some(order) = order {
                    line.pending(order.number, call);
                    pending.settle().watch(Arc::downgrade(&line), order.number);
                }
                if !pending.is_settled() {
                    if self.profile.is_some() {
                        self.observe(place, crate::EvaluationEvent::Pending, None);
                    }
                    self.stopping = Some(RawDemand {
                        call,
                        place,
                        chain: chain(&self.tasks, &self.below, place),
                        settle: pending.settle().clone(),
                    });
                    self.ahead = order.is_some();
                }
                self.tasks.push(Task::Receive {
                    op,
                    place,
                    call,
                    pending,
                    order: order.map(|order| (Arc::downgrade(&line), order.number)),
                });
                return;
            }
        };
        if let Err(error) = self.received_answer(call, op, place, answer) {
            self.tasks.push(Task::Fail(Box::new(error)));
        }
    }

    fn received_answer(
        &mut self,
        call: CallId,
        op: OpId,
        place: Span,
        answer: Given,
    ) -> Result<(), EvalError> {
        match answer {
            Given::Failure(failure) if failure.argument_of == Some(call) => {
                Err(self.failed(place, failure))
            }
            answer => self.test_answer(op, place, answer, false),
        }
    }

    /// The failure of a call written at `place` whose result a host gave
    /// as `failure`, a failure of this program: the call's answer records
    /// it, and the call fails with it, keeping its trace, with the call's
    /// place added. See [`crate::RawAnswer::Failure`].
    fn failed(&mut self, place: Span, mut failure: EvalError) -> EvalError {
        record(&mut failure, TraceStep::Call(place));
        // The error remembers the failure, as one caught does, so that each
        // call that needs the answer throws it with its trace.
        let remembered = match failure.error.as_deref().filter(|_| !failure.is_abort()) {
            Some(Value::Marked(marked)) => Some(Value::Marked(Arc::new(Marked::new(
                marked.mark.clone(),
                marked.value.clone(),
                Some(Arc::new(failure.clone())),
            )))),
            _ => None,
        };
        if let Some(remembered) = remembered {
            failure.error = Some(Box::new(remembered));
        }
        self.refuse(failure)
    }

    /// Tests `answer`, the host's answer to a call of `op` written at
    /// `place`, against the operation's declaration, and goes on as
    /// [`Task::Answered`] says: a value against the type it gives, and an
    /// error, or the error of a failure, against the errors it throws, as a
    /// host that answers at once or later must keep to its declaration
    /// either way (the reviewer's ruling 2 on step 6). An abort or a
    /// failure of a program with no `Error` passes through as it is.
    pub(super) fn test_answer(
        &mut self,
        op: OpId,
        place: Span,
        answer: Given,
        checked: bool,
    ) -> Result<(), EvalError> {
        let operation = self.program.operation(op);
        let throws = || RtType::union(operation.throws.clone());
        let (value, ty, error, failure) = match answer {
            Given::Value(value) => (value, operation.result.clone(), false, None),
            Given::Handle(value, handle_type) => {
                let value = value
                    .take()
                    .ok_or_else(|| EvalError::new(ErrorKind::ForeignValue, place))?;
                self.test_handle_answer(op, place, &value, handle_type);
                return Ok(());
            }
            Given::Error(error) => (error, throws(), true, None),
            Given::Failure(failure) if failure.is_abort() => {
                return Err(self.failed(place, failure));
            }
            Given::Failure(failure) => match failure.error.as_deref().cloned() {
                Some(error) => (error, throws(), true, Some(Box::new(failure))),
                None => return Err(self.failed(place, failure)),
            },
        };
        self.tasks.push(Task::Answered {
            op,
            place,
            error,
            failure,
        });
        self.values.push(value.clone());
        self.test_type(Box::new(TypeTesting::host_answer(
            self.program,
            value,
            ty,
            checked,
        )));
        Ok(())
    }

    fn test_handle_answer(&mut self, op: OpId, place: Span, value: &Lazy, ty: Option<RtType>) {
        // Only a handle checked against the whole declared result can
        // vouch for a generic callback's missing type arguments. Still
        // force and test the answer, including every nested part, in
        // the same order as for a raw answer.
        let checked = ty.is_some_and(|ty| {
            self.program
                .type_fits(&ty, &self.program.operation(op).result)
        });
        self.tasks.push(Task::TestHandleAnswer(op, place, checked));
        self.force_at(value, Some(place));
    }

    /// Goes on after the host answered a call of `op`, written at `place`:
    /// takes whether the answer fits the declaration off the value stack,
    /// and gives the answer, which is under it, or throws it if it is an
    /// error, or fails with `failure`, if the error is a failure's. A host
    /// that broke the declaration aborts.
    pub(super) fn answered(
        &mut self,
        op: OpId,
        place: Span,
        error: bool,
        failure: Option<Box<EvalError>>,
    ) -> Result<(), EvalError> {
        let fits = boolean(self.pop());
        let operation = self.program.operation(op);
        if !fits {
            let answer = self.pop().to_string();
            let answer = match answer.char_indices().nth(MAX_ANSWER_SHOWN) {
                Some((at, _)) => format!("{}…", &answer[..at]),
                None => answer,
            };
            let allowed = if error {
                (!operation.throws.is_empty())
                    .then(|| RtType::union(operation.throws.clone()).to_string().into())
            } else {
                Some(operation.result.to_string().into())
            };
            let kind = ErrorKind::BrokeDeclaration {
                operation: operation.name.clone(),
                answer: answer.into(),
                allowed,
                error,
            };
            return Err(EvalError::new(kind, place));
        }
        if !error {
            return Ok(());
        }
        let error = self.pop();
        match failure {
            Some(failure) => Err(self.failed(place, *failure)),
            None => Err(self.refuse(thrown(error, place))),
        }
    }

    /// Records `error` as the answer of the call whose answer is being
    /// computed, on the top of the task stack, and gives it, to be thrown
    /// by the call. The answer records it without failing in its own
    /// context: the call throws it in the context it is written in, as
    /// does each identical call that needs the answer later.
    fn refuse(&mut self, error: EvalError) -> EvalError {
        let Some(Task::Fill { lazy, .. }) = self.tasks.pop() else {
            unreachable!("an answer is given while it is being computed");
        };
        if let Some(Task::Restore(_)) = self.tasks.last() {
            let Some(Task::Restore(context)) = self.tasks.pop() else {
                unreachable!("looked at above");
            };
            self.context = context;
        }
        let waited = lazy.refuse(Arc::new(error.clone()));
        self.finished(waited);
        error
    }

    pub(super) fn receive(
        &mut self,
        op: OpId,
        place: Span,
        call: CallId,
        pending: Pending,
        order: Option<(Weak<Line>, u64)>,
    ) -> Result<(), EvalError> {
        match pending.answer() {
            Some(given) => {
                // A different run can take this work up. Report the
                // failure on the line that issued the call. Whether a
                // handle fails is known once its value is computed.
                if let Some((line, number)) = order {
                    if matches!(given, Given::Handle(..)) {
                        self.tasks.push(Task::Received(line, number));
                    } else if let Some(line) = line.upgrade() {
                        line.received(number, !matches!(given, Given::Value(_)));
                    }
                }
                self.received_answer(call, op, place, given)?;
            }
            // Work is taken up once what it waits for is given, so this
            // is only when another run took it up and set it aside
            // again since that was seen: wait again.
            None => {
                let demand = RawDemand {
                    call,
                    place,
                    chain: chain(&self.tasks, &self.below, place),
                    settle: pending.settle().clone(),
                };
                self.tasks.push(Task::Receive {
                    op,
                    place,
                    call,
                    pending,
                    order,
                });
                self.stopping = Some(demand);
            }
        }
        Ok(())
    }
}
