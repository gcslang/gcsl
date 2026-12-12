//! Requests into a loaded program and values they give to the host.

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use gcsl2_diagnostics::Label;
use gcsl2_runtime::{
    ErrorKind, EvalError, LazyValue, List, Marked, Object, RawAnswer, RawCall, RawDemand, Run,
    RunStop, TraceStep,
};

use crate::program::{CallableParameter, DeferredCall, ProgramData};
use crate::{
    CallId, Diagnostic, ExternValue, Float, Identity, Int, Key, Mark, Mismatch, OperationInfo,
    Order, Program, Range, RtType, Span, SteppedRange, Value,
};

/// How far to compute a value in a request.
pub enum Want {
    /// Compute the value itself.
    Look(Handle),
    /// Compute the value and its parts in full.
    Complete(Handle),
    /// Calls a callable with positional arguments and looks at its result.
    Call {
        /// The callable to invoke.
        callable: Callable,
        /// Arguments from the calling program, still lazy.
        args: Vec<Handle>,
    },
}

/// Work that a host can run on one thread at a time and move between runs.
pub struct Request {
    program: Program,
    target: Handle,
    run: Option<Run>,
    finished: Option<Result<Handle, Failure>>,
    overtaken: Vec<CallId>,
    access: Option<Arc<ArgumentAccess>>,
    _one_thread: PhantomData<Cell<()>>,
}

/// What a request reports when it stops.
#[derive(Debug)]
pub enum Stop {
    /// Every call the request found it needs to wait for. The batch can
    /// change as work progresses. Its positions do not give the order of
    /// effects. Use [`OperationCall::order`](crate::OperationCall::order)
    /// to perform calls in sequence on each main line, skipping calls
    /// reported by [`Request::overtaken`].
    Waiting(Vec<Demand>),
    /// The value requested, or the failure that stopped it.
    Finished(Result<Handle, Failure>),
}

impl Request {
    pub(crate) fn new(program: &Program, want: Want) -> Self {
        let (target, complete, access, valid) = match want {
            Want::Look(handle) => (handle, false, None, true),
            Want::Complete(handle) => (handle, true, None, true),
            Want::Call { callable, args } => {
                let valid = callable.handle.belongs_to(program)
                    && args
                        .iter()
                        .all(|arg| arg.belongs_to(program) && arg.can_escape());
                let access = callable.handle.access.clone();
                let place = access
                    .as_ref()
                    .map_or_else(|| program.entry_place(), |access| access.place);
                let (ty, instance) = match callable.handle.view_type() {
                    RtType::Callable(signature) => (signature.result.clone(), Some(signature)),
                    _ => (RtType::Any, None),
                };
                let args = args
                    .into_iter()
                    .map(|arg| {
                        let ty = arg.ty.clone();
                        (arg.into_lazy(place), ty)
                    })
                    .collect();
                let target = Handle::new(
                    program,
                    callable
                        .handle
                        .into_lazy(place)
                        .call_as(args, instance, place),
                    ty,
                );
                (target, false, access, valid)
            }
        };
        let (run, finished) = if valid && target.belongs_to(program) {
            (
                Some(Run::for_value(
                    program.0.graph.clone(),
                    target.value.clone(),
                    complete,
                )),
                None,
            )
        } else {
            let error = EvalError::new(ErrorKind::ForeignValue, program.entry_place());
            (None, Some(Err(Failure::new(program, error))))
        };
        Self {
            program: program.clone(),
            target,
            run,
            finished,
            overtaken: Vec::new(),
            access,
            _one_thread: PhantomData,
        }
    }

    /// Runs until the request waits for a host or finishes. A finished
    /// request gives its result again.
    pub fn run(&mut self) -> Stop {
        self.drive(None)
    }

    /// Run as in [`Self::run`], adding observations to `profile`. Pass
    /// the same profile again after a wait to include the whole request.
    /// Reading a finished result adds no events.
    pub fn run_profiled(&mut self, profile: &mut crate::EvaluationProfile) -> Stop {
        self.drive(Some(profile))
    }

    fn drive(&mut self, profile: Option<&mut crate::EvaluationProfile>) -> Stop {
        if let Some(result) = &self.finished {
            return Stop::Finished(result.clone());
        }
        if let Some(access) = &self.access
            && access
                .scope
                .as_ref()
                .is_some_and(|scope| scope.upgrade().is_none())
        {
            let failure = Failure::new(
                &self.program,
                EvalError::new(
                    ErrorKind::HostCall(
                        "a call-only argument was kept after its callback returned".into(),
                    ),
                    access.place,
                ),
            );
            self.run = None;
            self.finished = Some(Err(failure.clone()));
            return Stop::Finished(Err(failure));
        }
        let run = self.run.as_mut().expect("an unfinished request has a run");
        let stop = match profile {
            Some(profile) => run.step_profiled(profile),
            None => run.step(),
        };
        self.overtaken.extend(run.overtaken());
        match stop {
            RunStop::Waiting(demands) => Stop::Waiting(
                demands
                    .into_iter()
                    .map(|raw| Demand::new(&self.program, raw))
                    .collect(),
            ),
            RunStop::Finished(result) => {
                let result = result.map(|_| self.target.clone()).map_err(|mut error| {
                    if let Some(access) = &self.access {
                        error.argument_of = Some(access.call);
                    }
                    Failure::new(&self.program, error)
                });
                self.finished = Some(result.clone());
                self.run = None;
                Stop::Finished(result)
            }
        }
    }

    /// Takes the ordered calls overtaken by an earlier failure or cancelled
    /// by a failed parallel sibling since this was last called. Ask after
    /// each stop. A call of the program's
    /// top-level work is told to the first request that stops after its
    /// line found it overtaken, whichever request issued it.
    pub fn overtaken(&mut self) -> Vec<CallId> {
        std::mem::take(&mut self.overtaken)
    }
}

/// A call a request needs, with the chain of places that needed it.
#[derive(Debug)]
pub struct Demand {
    /// The call whose answer is needed.
    pub call: CallId,
    /// Where the call is written.
    pub place: Span,
    /// The source locations in the trace, innermost first. If the request
    /// waits for a value that another request computes, while that
    /// request's callback answers this call on another thread, the chain
    /// goes from the call to this request's own places: the other
    /// request's, from the value to the call, are left out.
    pub chain: Vec<Span>,
    raw: RawDemand,
    program: Program,
}

impl Demand {
    fn new(program: &Program, mut raw: RawDemand) -> Self {
        // The public demand only needs source spans. Retain the raw
        // settlement and callback data without keeping a second trace.
        let chain = std::mem::take(&mut raw.chain)
            .into_iter()
            .map(|step| step.span())
            .collect();
        Self {
            call: raw.call,
            place: raw.place,
            chain,
            raw,
            program: program.clone(),
        }
    }

    /// The operation and arguments for a call recorded by
    /// [`Bindings::defer_all`](crate::Bindings::defer_all). A callable
    /// among them that the call can only call can be called until the
    /// call is answered.
    pub fn deferred_call(&self) -> Option<Call<'_>> {
        let call = self.raw.attachment::<DeferredCall>()?;
        let operation = self.program.0.graph.program().operation(call.op);
        let mut args = Vec::with_capacity(call.args().len());
        for (arg, ty) in call.args().iter().zip(&operation.params) {
            args.push(Handle::new(&self.program, arg.handle()?, ty.clone()));
        }
        Call::grant_access(
            &mut args,
            &call.callables,
            self.call,
            call.place,
            call.scope.as_ref(),
        );
        Some(Call {
            program: &self.program,
            operation,
            args,
            id: self.call,
            order: call.order,
            place: call.place,
            chain: self.chain.clone(),
            _scope: None,
        })
    }

    /// Takes the one way to answer a call deferred by the fallback
    /// binding. Other demands for the same call share this token.
    pub fn take_fulfil(&self) -> Option<Fulfil> {
        self.raw
            .attachment::<DeferredCall>()?
            .fulfil
            .lock()
            .expect("taking a fulfilment did not panic")
            .take()
    }

    /// Whether the call's answer is ready.
    pub fn is_settled(&self) -> bool {
        self.raw.is_settled()
    }

    /// Calls `wake` on the thread that settles the demand, or on this
    /// thread before returning if it is already settled.
    pub fn on_settled(&self, wake: impl FnOnce() + Send + 'static) {
        self.raw.on_settled(wake);
    }
}

/// A failed request, with a diagnostic and source locations.
#[derive(Clone, Debug)]
pub struct Failure {
    /// The error that was thrown or given as the reason for an abort.
    pub error: Option<Handle>,
    /// The places that needed the failing value, innermost first, after
    /// applying the program's library trace option.
    pub trace: Vec<Span>,
    /// The diagnostic for the failure.
    pub diagnostic: Arc<Diagnostic>,
    details: Arc<FailureDetails>,
}

#[derive(Clone, Debug)]
struct FailureDetails {
    full_diagnostic: Arc<Diagnostic>,
    program: Weak<ProgramData>,
    runtime: EvalError,
}

impl Failure {
    /// The status requested by `process.exit`, if this is how the
    /// program ended. A host application keeps control of its own process.
    pub fn exit_status(&self) -> Option<u8> {
        match self.details.runtime.kind {
            ErrorKind::Exit(status) => Some(status),
            _ => None,
        }
    }

    /// Whether the evaluation aborted and could never have caught this
    /// failure.
    pub fn is_abort(&self) -> bool {
        self.details.runtime.is_abort()
    }

    /// The original failure with its unfiltered source positions and trace.
    pub fn runtime_error(&self) -> &EvalError {
        &self.details.runtime
    }

    /// The diagnostic with the library's own source and trace included.
    pub fn full_diagnostic(&self) -> &Diagnostic {
        &self.details.full_diagnostic
    }

    fn new(program: &Program, runtime: EvalError) -> Self {
        let message = |error: &EvalError| {
            program.0.graph.message(error).unwrap_or_else(|| {
                error
                    .error
                    .as_deref()
                    .map_or_else(|| "an error".to_owned(), ToString::to_string)
            })
        };
        let library = |span: Span| program.0.library_files.contains(&span.file);
        let reason = library(runtime.span)
            .then(|| runtime.aborted_from())
            .flatten();
        let original = reason.map(|reason| reason.to_diagnostic_with(&message));
        let mut full_diagnostic = runtime.to_diagnostic_with(&message);
        if let Some(original) = &original {
            let leading = Label {
                span: original.primary.span,
                message: "the error that caused this abort".into(),
                related: true,
            };
            full_diagnostic.secondary.splice(
                0..0,
                std::iter::once(leading).chain(original.secondary.iter().cloned()),
            );
        }
        let full_diagnostic = Arc::new(full_diagnostic);
        let error = runtime
            .error
            .as_deref()
            .cloned()
            .map(|value| program.wrap_value(value, RtType::Any));
        let show_library = program.0.library_trace;
        let mut trace: Vec<_> = reason
            .into_iter()
            .flat_map(|error| {
                std::iter::once(error.span).chain(error.trace.iter().map(TraceStep::span))
            })
            .chain(runtime.trace.iter().map(TraceStep::span))
            .collect();
        let diagnostic = if show_library {
            full_diagnostic.clone()
        } else {
            let mut diagnostic = (*full_diagnostic).clone();
            if library(runtime.span) {
                // The error forwarded by a library abort may already have
                // an author location, as when a formatter calls user code.
                let origin = reason.zip(original.as_ref());
                let author = origin
                    .and_then(|(reason, original)| {
                        if library(reason.span) {
                            library_boundary(program, reason)
                                .map(|(step, label)| (step + 1, step + 1, label))
                        } else {
                            Some((0, 0, original.primary.clone()))
                        }
                    })
                    .or_else(|| {
                        let (step, label) = library_boundary(program, &runtime)?;
                        // The original diagnostic also labels its causes,
                        // which are not steps in the host's trace.
                        let (trace_offset, label_offset) =
                            origin.map_or((0, 0), |(reason, original)| {
                                (1 + reason.trace.len(), 1 + original.secondary.len())
                            });
                        Some((trace_offset + step, label_offset + step, label))
                    });
                if let Some((trace_index, label_index, label)) = author {
                    diagnostic.primary = label;
                    diagnostic.secondary.remove(label_index);
                    trace.remove(trace_index);
                }
            }
            diagnostic.secondary.retain(|label| !library(label.span));
            trace.retain(|&span| !library(span));
            Arc::new(diagnostic)
        };
        Self {
            error,
            trace,
            diagnostic,
            details: Arc::new(FailureDetails {
                full_diagnostic,
                program: Arc::downgrade(&program.0),
                runtime,
            }),
        }
    }

    fn into_runtime(self) -> EvalError {
        Arc::unwrap_or_clone(self.details).runtime
    }
}

/// Where a failure in the library first reaches the author's code.
fn library_boundary(program: &Program, error: &EvalError) -> Option<(usize, Label)> {
    let library = &program.0.library_files;
    let (index, step) = error
        .trace
        .iter()
        .enumerate()
        .find(|(_, step)| !library.contains(&step.span().file))?;
    let name = match *step {
        TraceStep::DefinedCall { definition, .. } if library.contains(&definition.file) => {
            library_call_name(program, definition)
        }
        _ => "the library".into(),
    };
    let message = match error.kind {
        ErrorKind::Aborted(_) => format!("{name} aborted here"),
        ErrorKind::Exit(_) => "exit requested here".to_owned(),
        ErrorKind::Thrown => format!("{name} threw this"),
        _ => format!("{name} failed here"),
    };
    let label = Label {
        span: step.span(),
        message,
        related: false,
    };
    Some((index, label))
}

fn library_call_name(program: &Program, definition: Span) -> String {
    use gcsl2_syntax::ast::Stmt;

    let source = program.sources().file(definition.file);
    let name = &source.text()[definition.range];
    let syntax = gcsl2_syntax::parse(definition.file, source.text()).syntax();
    let implementation = syntax
        .covering_element(definition.range)
        .parent()
        .and_then(|node| {
            node.ancestors().find_map(|node| match Stmt::cast(node) {
                Some(Stmt::Impl(implementation)) => Some(implementation),
                _ => None,
            })
        });
    match implementation.and_then(|implementation| implementation.self_ty()) {
        Some(ty) => format!("`{}.{name}`", ty.syntax().text()),
        None => format!("`{name}`"),
    }
}

/// A host operation's arguments and source location.
pub struct Call<'a> {
    program: &'a Program,
    operation: &'a OperationInfo,
    args: Vec<Handle>,
    id: CallId,
    order: Option<Order>,
    place: Span,
    chain: Vec<Span>,
    _scope: Option<Arc<()>>,
}

#[derive(Clone)]
struct ArgumentAccess {
    call: CallId,
    place: Span,
    /// Escaping parameters have no callback lifetime limit.
    scope: Option<Weak<()>>,
}

impl<'a> Call<'a> {
    fn grant_access(
        args: &mut [Handle],
        callables: &[CallableParameter],
        call: CallId,
        place: Span,
        scope: Option<&Arc<()>>,
    ) {
        for param in callables {
            let scope = (!param.escaping).then(|| {
                Arc::downgrade(scope.expect("a call with call-only arguments has a scope"))
            });
            args[param.index].access = Some(Arc::new(ArgumentAccess { call, place, scope }));
        }
    }

    pub(crate) fn new(
        program: &'a Program,
        raw: &'a RawCall<'_>,
        callables: &[CallableParameter],
        scope: Option<Arc<()>>,
    ) -> Self {
        let operation = raw.operation();
        let mut args: Vec<_> = raw
            .args()
            .iter()
            .zip(&operation.params)
            .map(|(arg, ty)| Handle::new(program, arg.clone(), ty.clone()))
            .collect();
        Self::grant_access(&mut args, callables, raw.id(), raw.place(), scope.as_ref());
        Self {
            program,
            operation,
            args,
            id: raw.id(),
            order: raw.order(),
            place: raw.place(),
            chain: raw.chain().iter().map(TraceStep::span).collect(),
            _scope: scope,
        }
    }

    /// The operation's declaration.
    pub fn operation(&self) -> &OperationInfo {
        self.operation
    }

    /// The arguments in parameter order, including the receiver for a method.
    pub fn args(&self) -> &[Handle] {
        &self.args
    }

    /// Keeps a callable argument declared `escaping` for later use.
    ///
    /// # Errors
    ///
    /// If the argument is missing, call-only, or has a non-callable type.
    pub fn keep(&self, arg: usize) -> Result<Callable, NotEscaping> {
        let handle = self.args.get(arg).ok_or(NotEscaping)?;
        if handle
            .access
            .as_ref()
            .is_none_or(|access| access.scope.is_some())
        {
            return Err(NotEscaping);
        }
        handle.callable().map_err(|_| NotEscaping)
    }

    pub(crate) fn exit(&self, status: u8) -> Answer {
        Answer::Failure(Failure::new(
            self.program,
            EvalError::new(ErrorKind::Exit(status), self.place),
        ))
    }

    pub(crate) fn mismatch(&self, mismatch: Mismatch) -> Answer {
        let kind = ErrorKind::BrokeDeclaration {
            operation: self.operation.name.clone(),
            answer: mismatch.to_string().into(),
            allowed: None,
            error: false,
        };
        Answer::Failure(Failure::new(self.program, EvalError::new(kind, self.place)))
    }

    /// The answer to a call whose argument at `index` a typed binding could
    /// not convert, though it is of the parameter's declared type: the
    /// program gave a value the host cannot take. The call throws
    /// `Error::InvalidArgument` if the operation declares that it does, and
    /// otherwise aborts, naming the argument, since a `try` must not catch
    /// an error the declaration does not allow.
    pub(crate) fn argument_not_taken(&self, index: usize, mismatch: Mismatch) -> Answer {
        let parameter: Arc<str> = self
            .operation
            .param_names
            .get(index)
            .cloned()
            .unwrap_or_else(|| (index + 1).to_string().into());
        let reason = mismatch.to_string();
        let error = self.program.make(
            "prelude:Error::InvalidArgument",
            Value::object([
                ("parameter", Value::String(parameter.clone())),
                ("reason", Value::String(reason.as_str().into())),
            ]),
        );
        let graph = &self.program.0.graph;
        if let Ok(error) = error
            && graph.check_value(error.clone(), RtType::union(self.operation.throws.clone()))
        {
            return Answer::Error(error);
        }
        let kind = ErrorKind::ArgumentNotTaken(Box::new(gcsl2_runtime::ArgumentNotTaken {
            operation: self.operation.name.clone(),
            parameter,
            position: index + 1,
            reason: reason.into(),
        }));
        Answer::Failure(Failure::new(self.program, EvalError::new(kind, self.place)))
    }

    /// The call's identifier, as a demand reports it.
    pub fn id(&self) -> CallId {
        self.id
    }

    /// The call's place on its main line, for an ordered operation.
    pub fn order(&self) -> Option<Order> {
        self.order
    }

    /// Where the call is written.
    pub fn place(&self) -> Span {
        self.place
    }

    /// The places that needed the call, innermost first.
    pub fn chain(&self) -> &[Span] {
        &self.chain
    }

    /// The loaded program that issued the call.
    pub fn program(&self) -> &Program {
        self.program
    }

    /// Makes a pending answer for this call.
    pub fn pending(&self) -> (Pending, Fulfil) {
        Pending::at(self.program, self.place)
    }
}

/// The argument cannot be kept as an escaping callable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotEscaping;

impl fmt::Display for NotEscaping {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the argument is not an escaping callable")
    }
}

impl std::error::Error for NotEscaping {}

/// An operation's answer, checked against its declaration.
#[derive(Debug)]
pub enum Answer {
    /// A value given by the host.
    Value(Value),
    /// A value of the calling program.
    Handle(Handle),
    /// A member of `Error` that the operation throws.
    Error(Value),
    /// A failure from a request into the calling program.
    Failure(Failure),
    /// A result the host can give later.
    Pending(Pending),
}

impl Answer {
    pub(crate) fn into_raw(self, program: &Program, place: Span) -> RawAnswer {
        let origin = Arc::downgrade(&program.0);
        match self {
            Self::Value(value) if program.accepts_raw(&value) => RawAnswer::Value(value),
            Self::Handle(handle) if handle.belongs_to(program) && handle.can_escape() => {
                RawAnswer::Handle(handle.into_lazy(place))
            }
            Self::Error(error) if program.accepts_raw(&error) => RawAnswer::Error(error),
            Self::Failure(failure) if failure.details.program.ptr_eq(&origin) => {
                RawAnswer::Failure(failure.into_runtime())
            }
            Self::Pending(pending) if pending.program.ptr_eq(&origin) => {
                RawAnswer::Pending(pending.raw)
            }
            _ => RawAnswer::Failure(EvalError::new(ErrorKind::ForeignValue, place)),
        }
    }
}

/// An answer that a host can give later. Clones refer to the same result.
#[derive(Clone, Debug)]
pub struct Pending {
    pub(crate) raw: gcsl2_runtime::Pending,
    program: Weak<ProgramData>,
}

/// The one way to give a pending answer. Dropping it leaves the answer pending.
pub struct Fulfil {
    raw: gcsl2_runtime::Fulfil,
    program: Weak<ProgramData>,
    place: Span,
}

impl Pending {
    pub(crate) fn new(program: &Program) -> (Self, Fulfil) {
        Self::at(program, program.entry_place())
    }

    pub(crate) fn at(program: &Program, place: Span) -> (Self, Fulfil) {
        let (pending, fulfil) = gcsl2_runtime::Pending::new();
        let origin = Arc::downgrade(&program.0);
        (
            Self {
                raw: pending,
                program: origin.clone(),
            },
            Fulfil {
                raw: fulfil,
                program: origin,
                place,
            },
        )
    }

    /// Whether the answer has been given.
    pub fn is_settled(&self) -> bool {
        self.raw.is_settled()
    }
}

impl Fulfil {
    fn give_raw(self, value: Value, error: bool) {
        if self
            .program
            .upgrade()
            .is_some_and(|program| Program(program).accepts_raw(&value))
        {
            if error {
                self.raw.error(value);
            } else {
                self.raw.value(value);
            }
        } else {
            self.raw
                .failure(EvalError::new(ErrorKind::ForeignValue, self.place));
        }
    }

    /// Gives a value to the operation.
    pub fn value(self, value: impl Into<Value>) {
        self.give_raw(value.into(), false);
    }

    /// Gives an existing value of the calling program.
    pub fn handle(self, handle: Handle) {
        if handle.can_escape() && self.program.ptr_eq(&Arc::downgrade(&handle.program.0)) {
            let graph = handle.program.0.graph.clone();
            let ty = handle.ty.clone();
            self.raw
                .typed_handle(&graph, handle.into_lazy(self.place), Some(ty));
        } else {
            self.raw
                .failure(EvalError::new(ErrorKind::ForeignValue, self.place));
        }
    }

    /// Gives an error that the operation throws.
    pub fn error(self, error: Value) {
        self.give_raw(error, true);
    }

    /// Gives a failure from a request into the calling program.
    pub fn failure(self, failure: Failure) {
        if self.program.ptr_eq(&failure.details.program) {
            self.raw.failure(failure.into_runtime());
        } else {
            self.raw
                .failure(EvalError::new(ErrorKind::ForeignValue, self.place));
        }
    }
}

/// A value of a loaded program. Holding it keeps the program alive.
#[derive(Clone)]
pub struct Handle {
    program: Program,
    value: LazyValue,
    ty: RtType,
    access: Option<Arc<ArgumentAccess>>,
    receiver: Option<LazyValue>,
    /// Whether it is an argument given to a typed binding, or a part of
    /// one, whose type the loader checked against the binding's: then a
    /// conversion takes it as the binding expects, without asking its
    /// type again, which a part can lack (see [`Handle::view`]).
    trusted: bool,
}

impl fmt::Debug for Handle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Handle")
            .field("type", &self.ty)
            .finish_non_exhaustive()
    }
}

impl Handle {
    pub(crate) fn new(program: &Program, value: LazyValue, ty: RtType) -> Self {
        Self {
            program: program.clone(),
            value,
            ty,
            access: None,
            receiver: None,
            trusted: false,
        }
    }

    /// It, as an argument given to a typed binding: see the `trusted`
    /// field.
    pub(crate) fn trusted(&self) -> Self {
        Self {
            trusted: true,
            ..self.clone()
        }
    }

    /// A part of it, of type `ty`: trusted if it is.
    fn part(&self, value: LazyValue, ty: RtType) -> Self {
        Self {
            trusted: self.trusted,
            ..Self::new(&self.program, value, ty)
        }
    }

    fn belongs_to(&self, program: &Program) -> bool {
        Arc::ptr_eq(&self.program.0, &program.0)
    }

    fn can_escape(&self) -> bool {
        self.access
            .as_ref()
            .is_none_or(|access| access.scope.is_none())
    }

    fn into_lazy(self, place: Span) -> LazyValue {
        match self.receiver {
            Some(receiver) => self.value.bind_to(receiver, place),
            None => self.value,
        }
    }

    /// The value's static type at the boundary where the handle was made.
    pub fn ty(&self) -> &RtType {
        &self.ty
    }

    /// How the value was made, from its code and inputs. This is available
    /// without computing it and stays the same after computation. See
    /// [`Identity::is_portable`] for whether another load of the program
    /// gives it too.
    pub fn identity(&self) -> Identity {
        self.program.0.graph.identity(&self.value)
    }

    /// The computed outer contents, with parts identified by how they were
    /// made. Returns `None` until the outer value has been computed.
    pub fn contents_identity(&self) -> Option<Identity> {
        self.program.0.graph.contents_identity(&self.value)
    }

    /// The outstanding calls reachable through this value and its parts.
    /// This computes nothing and can include calls the value never needs.
    pub fn depends_on(&self) -> Vec<CallId> {
        self.program.0.graph.dependencies(&self.value)
    }

    pub(crate) fn value(&self) -> Option<Value> {
        self.value.value()
    }

    pub(crate) fn callable(&self) -> Result<Callable, Mismatch> {
        if self.trusted
            || matches!(self.value().map(Value::plain), Some(Value::Function(_)))
            || self
                .program
                .0
                .graph
                .program()
                .type_fits(&self.ty, &RtType::AnyCallable)
        {
            Ok(Callable {
                handle: self.clone(),
            })
        } else {
            Err(Mismatch::new("expected a callable"))
        }
    }

    /// The underlying container and the handle that gives its parts their
    /// declared types and binds methods to the right receiver.
    pub(crate) fn unmarked(&self) -> Option<(Cow<'_, Self>, Value)> {
        let mut handle = Cow::Borrowed(self);
        let mut value = self.value()?;
        while let Value::Marked(marked) = value {
            handle = Cow::Owned(handle.payload(&marked));
            value = marked.value().clone();
        }
        Some((handle, value))
    }

    /// Follows aliases to find the shape whose parts the host sees.
    fn view_type(&self) -> RtType {
        use gcsl2_runtime::types::TypeDefKind;

        let mut ty = self.ty.clone();
        let ir = self.program.0.graph.program();
        let mut seen = Vec::new();
        while let RtType::Named(named) = &ty {
            if !matches!(ir.type_def(named.def).kind, TypeDefKind::Alias) {
                break;
            }
            if seen.contains(&named.def) {
                return RtType::Any;
            }
            seen.push(named.def);
            ty = ir.payload(named);
        }
        ty
    }

    fn payload(&self, marked: &Marked) -> Self {
        use gcsl2_runtime::types::TypeDefKind;

        let ir = self.program.0.graph.program();
        let ty = match self.view_type() {
            RtType::Named(named)
                if matches!(&ir.type_def(named.def).kind,
                    TypeDefKind::Distinct(mark) | TypeDefKind::Member { mark, .. }
                    if mark == marked.mark().id()) =>
            {
                ir.payload(&named)
            }
            RtType::Implicit(member) if &member.mark == marked.mark().id() => {
                member.payload.clone()
            }
            _ => RtType::Any,
        };
        let mut payload = self.program.wrap_value(marked.value().clone(), ty);
        payload.access = self.access.clone();
        payload.trusted = self.trusted;
        payload
    }

    /// Typed conversions can take one part at a time. The public view
    /// collects exactly the same handles, in the same order.
    fn list_items<'a>(
        &'a self,
        list: &'a List,
    ) -> Option<impl ExactSizeIterator<Item = (LazyValue, RtType)> + 'a> {
        let ty = self.view_type();
        Some((0..list.len()?).map(move |index| {
            let ty = match &ty {
                RtType::List(item) => (**item).clone(),
                RtType::Tuple(items) => items.get(index).cloned().unwrap_or(RtType::Any),
                _ => RtType::Any,
            };
            (list.lazy_item(index).expect("an item in the list"), ty)
        }))
    }

    fn object_fields<'a>(
        &'a self,
        object: &'a Object,
        ty: &'a RtType,
    ) -> impl Iterator<Item = (&'a Key, LazyValue, RtType)> + 'a {
        let ir = self.program.0.graph.program();
        object
            .shape()
            .fields()
            .iter()
            .zip(ir.field_types(ty, object.shape()))
            .enumerate()
            .map(move |(index, (field, ty))| {
                let value = object
                    .lazy_field(index)
                    .expect("a field in the object's shape");
                (&field.key, value, ty)
            })
    }

    /// Conversions borrow the handle for one item at a time. A conversion
    /// that keeps it takes its own copy, with the item's value and type.
    pub(crate) fn convert_items<T>(
        &self,
        list: &List,
        convert: impl Fn(&Self) -> Result<T, Mismatch>,
    ) -> Result<Vec<T>, Mismatch> {
        let items = self
            .list_items(list)
            .ok_or_else(|| Mismatch::new("expected a list"))?;
        let mut converted = Vec::with_capacity(items.len());
        let mut item = self.part(self.value.clone(), RtType::Any);
        for (value, ty) in items {
            item.value = value;
            item.ty = ty;
            converted.push(convert(&item)?);
        }
        Ok(converted)
    }

    pub(crate) fn convert_fields<T, R: FromIterator<T>>(
        &self,
        object: &Object,
        convert: impl Fn(&Key, &Self) -> T,
    ) -> R {
        let mut field = self.part(self.value.clone(), RtType::Any);
        field.receiver = Some(self.value.clone());
        self.object_fields(object, &self.view_type())
            .map(|(key, value, ty)| {
                field.value = value;
                field.ty = ty;
                convert(key, &field)
            })
            .collect()
    }

    /// The value's own contents, after it has been computed.
    pub fn view(&self) -> Option<View> {
        Some(match self.value()? {
            Value::Int(value) => View::Int(value),
            Value::Float(value) => View::Float(value),
            Value::Bool(value) => View::Bool(value),
            Value::String(value) => View::String(value),
            Value::Bytes(value) => View::Bytes(value),
            Value::None => View::None,
            Value::Range(value) => View::Range(value),
            Value::SteppedRange(value) => View::SteppedRange(value),
            // A list's own value includes how many items it has: one whose
            // end has not been reached is not computed yet, as a host sees
            // it. Looking at it reaches its end.
            Value::List(list) => View::List(
                self.list_items(&list)?
                    .map(|(value, ty)| self.part(value, ty))
                    .collect(),
            ),
            Value::Object(object) => View::Object(
                self.object_fields(&object, &self.view_type())
                    .map(|(key, value, ty)| {
                        let mut field = self.part(value, ty);
                        field.receiver = Some(self.value.clone());
                        (key.clone(), field)
                    })
                    .collect(),
            ),
            Value::Marked(marked) => View::Marked {
                ty: marked.mark().clone(),
                payload: self.payload(&marked),
            },
            Value::Function(_) => View::Callable(Callable {
                handle: self.clone(),
            }),
            Value::Type(ty) => View::Type(ty),
            Value::Extern(value) => View::Extern(value),
        })
    }
}

/// One level of a computed value. A list's items and an object's fields
/// are handles that can be requested separately.
#[derive(Debug)]
pub enum View {
    /// An integer.
    Int(Int),
    /// A float.
    Float(Float),
    /// A boolean.
    Bool(bool),
    /// Text.
    String(Arc<str>),
    /// `Bytes`.
    Bytes(Arc<[u8]>),
    /// The value `none`.
    None,
    /// A range.
    Range(Range),
    /// A range with a stride other than one.
    SteppedRange(Arc<SteppedRange>),
    /// The items of a list.
    List(Vec<Handle>),
    /// The fields of an object, in order.
    Object(Vec<(Key, Handle)>),
    /// A marked type and its payload.
    Marked {
        /// The mark of the distinct type or enum member.
        ty: Mark,
        /// The value inside the mark.
        payload: Handle,
    },
    /// A function or lambda.
    Callable(Callable),
    /// A type.
    Type(Arc<RtType>),
    /// A host's value.
    Extern(ExternValue),
}

/// A callable value, which can describe its definition.
#[derive(Clone)]
pub struct Callable {
    handle: Handle,
}

impl fmt::Debug for Callable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Callable").finish_non_exhaustive()
    }
}

impl Callable {
    /// Whether the callable is known to need no host when invoked.
    /// An unresolved call is treated as needing a host. `None` if the
    /// callable has not been inspected yet.
    pub fn is_pure(&self) -> Option<bool> {
        let Value::Function(function) = self.handle.value()?.plain() else {
            return None;
        };
        Some(self.handle.program.0.graph.callable_is_pure(&function))
    }

    /// The callable's handle, which can be looked at before inspection.
    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    /// The definition behind this callable if its value is computed and
    /// comes from a declaration.
    pub fn definition(&self) -> Option<Definition> {
        let Value::Function(function) = self.handle.value()?.plain() else {
            return None;
        };
        let body = function.body();
        let program = &self.handle.program;
        let place = program.0.graph.program().body(body).definition()?;
        let identity = program
            .0
            .identities
            .lock()
            .expect("identity calculation did not panic")
            .body(body.0, body.1);
        let path = program
            .0
            .paths
            .get(&place.file)
            .map_or(Path::new(""), PathBuf::as_path);
        let (kind, name) = function.definition_name();
        // What is put on it is constants, computed with no host.
        let properties = gcsl2_runtime::definition_properties(&program.0.graph, body, place)
            .map(|computed| computed.expect("fallible properties were validated on load"))
            .unwrap_or_default();
        Some(Definition {
            kind: Arc::from(kind),
            name: Arc::from(name),
            directory: path.parent().unwrap_or(Path::new("")).to_path_buf(),
            place,
            properties,
            identity,
        })
    }
}

/// A named definition behind a callable.
#[derive(Clone, Debug)]
pub struct Definition {
    /// The kind of definition.
    pub kind: Arc<str>,
    /// The definition's name.
    pub name: Arc<str>,
    /// The directory that declares it.
    pub directory: PathBuf,
    /// Where its name is written.
    pub place: Span,
    /// The properties put on it, as `#[timeout(30)]`: see
    /// [`properties`](Self::properties).
    properties: Arc<[(Arc<str>, Value)]>,
    /// The identity of its code.
    identity: Identity,
}

impl Definition {
    /// The identity of the definition's code.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }

    /// The properties put on it, each its property's key, as
    /// `lib:timeout`, with its value: the object of its arguments, as
    /// `{ seconds = 30 }`, or for a `repeated` one a list of them, in the
    /// order they are written. They are not part of its identity.
    pub fn properties(&self) -> &[(Arc<str>, Value)] {
        &self.properties
    }
}
