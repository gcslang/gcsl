//! Requests into a loaded program and values they give to the host.

use std::cell::Cell;
use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use gcsl2_runtime::{
    ErrorKind, EvalError, LazyValue, RawAnswer, RawCall, RawDemand, Run, RunStop, TraceStep,
};

use crate::program::{DeferredCall, ProgramData};
use crate::{
    CallId, Diagnostic, ExternValue, Float, Identity, Int, Key, Mark, OperationInfo, Order,
    Program, Range, RtType, Span, Value,
};

/// How far to compute a value in a request.
pub enum Want {
    /// Compute the value itself.
    Look(Handle),
    /// Compute the value and its parts in full.
    Complete(Handle),
}

/// Work that a host can run on one thread at a time and move between runs.
pub struct Request {
    program: Program,
    target: Handle,
    run: Option<Run>,
    finished: Option<Result<Handle, Failure>>,
    overtaken: Vec<CallId>,
    _one_thread: PhantomData<Cell<()>>,
}

/// What a request reports when it stops.
#[derive(Debug)]
pub enum Stop {
    /// Every call the request found it needs to wait for.
    Waiting(Vec<Demand>),
    /// The value requested, or the failure that stopped it.
    Finished(Result<Handle, Failure>),
}

impl Request {
    pub(crate) fn new(program: &Program, want: Want) -> Self {
        let (target, complete) = match want {
            Want::Look(handle) => (handle, false),
            Want::Complete(handle) => (handle, true),
        };
        let (run, finished) = if target.belongs_to(program) {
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
            _one_thread: PhantomData,
        }
    }

    /// Runs until the request waits for a host or finishes. A finished
    /// request gives its result again.
    pub fn run(&mut self) -> Stop {
        if let Some(result) = &self.finished {
            return Stop::Finished(result.clone());
        }
        let run = self.run.as_mut().expect("an unfinished request has a run");
        let stop = run.step();
        self.overtaken.extend(run.overtaken());
        match stop {
            RunStop::Waiting(demands) => Stop::Waiting(
                demands
                    .into_iter()
                    .map(|raw| Demand::new(&self.program, raw))
                    .collect(),
            ),
            RunStop::Finished(result) => {
                let result = result
                    .map(|_| self.target.clone())
                    .map_err(|error| Failure::new(&self.program, error));
                self.finished = Some(result.clone());
                self.run = None;
                Stop::Finished(result)
            }
        }
    }

    /// Takes the ordered calls overtaken by an earlier failure since
    /// this was last called. Ask after each stop.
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
    /// The source locations in the trace, innermost first.
    pub chain: Vec<Span>,
    raw: RawDemand,
    program: Program,
}

impl Demand {
    fn new(program: &Program, raw: RawDemand) -> Self {
        Self {
            call: raw.call,
            place: raw.place,
            chain: raw.chain.iter().map(TraceStep::span).collect(),
            raw,
            program: program.clone(),
        }
    }

    /// The operation and arguments for a call recorded by
    /// [`Bindings::defer_all`](crate::Bindings::defer_all).
    pub fn deferred_call(&self) -> Option<Call<'_>> {
        let call = self.raw.attachment::<DeferredCall>()?;
        let operation = self.program.0.graph.program().operation(call.op);
        Some(Call {
            program: &self.program,
            operation,
            args: Call::handles(&self.program, operation, &call.args),
            id: self.call,
            order: call.order,
            place: call.place,
            chain: self.chain.clone(),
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
    /// The error that was thrown, when the failure has a value.
    pub error: Option<Handle>,
    /// The places that needed the failing value, innermost first.
    pub trace: Vec<Span>,
    /// The diagnostic for the failure.
    pub diagnostic: Arc<Diagnostic>,
    program: Weak<ProgramData>,
    runtime: Arc<EvalError>,
}

impl Failure {
    fn new(program: &Program, runtime: EvalError) -> Self {
        let diagnostic = runtime.to_diagnostic_with(&|error| {
            program.0.graph.message(error).unwrap_or_else(|| {
                error
                    .error
                    .as_deref()
                    .map_or_else(|| "an error".to_owned(), ToString::to_string)
            })
        });
        let error = runtime
            .error
            .as_deref()
            .cloned()
            .map(|value| program.wrap_value(value, RtType::Any));
        let trace = runtime.trace.iter().map(TraceStep::span).collect();
        Self {
            error,
            trace,
            diagnostic: Arc::new(diagnostic),
            program: Arc::downgrade(&program.0),
            runtime: Arc::new(runtime),
        }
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
}

impl<'a> Call<'a> {
    fn handles(program: &Program, operation: &OperationInfo, args: &[LazyValue]) -> Vec<Handle> {
        args.iter()
            .zip(&operation.params)
            .map(|(arg, ty)| Handle::new(program, arg.clone(), ty.clone()))
            .collect()
    }

    pub(crate) fn new(program: &'a Program, raw: &'a RawCall<'_>) -> Self {
        let operation = raw.operation();
        let args = Self::handles(program, operation, raw.args());
        Self {
            program,
            operation,
            args,
            id: raw.id(),
            order: raw.order(),
            place: raw.place(),
            chain: raw.chain().iter().map(TraceStep::span).collect(),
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
            Self::Handle(handle) if handle.belongs_to(program) => RawAnswer::Handle(handle.value),
            Self::Error(error) if program.accepts_raw(&error) => RawAnswer::Error(error),
            Self::Failure(failure) if failure.program.ptr_eq(&origin) => {
                RawAnswer::Failure(Arc::unwrap_or_clone(failure.runtime))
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
        if self.program.ptr_eq(&Arc::downgrade(&handle.program.0)) {
            self.raw.handle(&handle.program.0.graph, handle.value);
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
        if self.program.ptr_eq(&failure.program) {
            self.raw.failure(Arc::unwrap_or_clone(failure.runtime));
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
        }
    }

    fn belongs_to(&self, program: &Program) -> bool {
        Arc::ptr_eq(&self.program.0, &program.0)
    }

    /// The value's static type at the boundary where the handle was made.
    pub fn ty(&self) -> &RtType {
        &self.ty
    }

    /// The outstanding calls reachable through this value and its parts.
    /// This computes nothing and can include calls the value never needs.
    pub fn depends_on(&self) -> Vec<CallId> {
        self.program.0.graph.dependencies(&self.value)
    }

    pub(crate) fn value(&self) -> Option<Value> {
        self.value.value()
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

    /// The value's own contents, after it has been computed.
    pub fn view(&self) -> Option<View> {
        Some(match self.value()? {
            Value::Int(value) => View::Int(value),
            Value::Float(value) => View::Float(value),
            Value::Bool(value) => View::Bool(value),
            Value::String(value) => View::String(value),
            Value::None => View::None,
            Value::Range(value) => View::Range(value),
            Value::List(list) => {
                let ty = self.view_type();
                let items = (0..list.len())
                    .map(|index| {
                        let ty = match &ty {
                            RtType::List(item) => (**item).clone(),
                            RtType::Tuple(items) => {
                                items.get(index).cloned().unwrap_or(RtType::Any)
                            }
                            _ => RtType::Any,
                        };
                        Self::new(
                            &self.program,
                            list.lazy_item(index).expect("an item in the list"),
                            ty,
                        )
                    })
                    .collect();
                View::List(items)
            }
            Value::Object(object) => {
                let ty = self.view_type();
                let fields = object
                    .shape()
                    .fields()
                    .iter()
                    .enumerate()
                    .map(|(index, field)| {
                        let ty = match &ty {
                            RtType::Object(ty) => ty
                                .fields
                                .iter()
                                .find(|(key, _, _)| key.same(&field.key))
                                .map(|(_, _, ty)| ty.clone())
                                .unwrap_or(RtType::Any),
                            _ => RtType::Any,
                        };
                        let value = object
                            .lazy_field(index)
                            .expect("a field in the object's shape");
                        (field.key.clone(), Self::new(&self.program, value, ty))
                    })
                    .collect();
                View::Object(fields)
            }
            Value::Marked(marked) => {
                use gcsl2_runtime::types::TypeDefKind;

                let ir = self.program.0.graph.program();
                let ty = match self.view_type() {
                    RtType::Named(named)
                        if matches!(&ir.type_def(named.def).kind,
                            TypeDefKind::Distinct(mark) | TypeDefKind::Member { mark, .. }
                            if *mark == marked.mark.id) =>
                    {
                        ir.payload(&named)
                    }
                    RtType::Implicit(member) if member.mark == marked.mark.id => {
                        member.payload.clone()
                    }
                    _ => RtType::Any,
                };
                View::Marked {
                    ty: marked.mark.clone(),
                    payload: self.program.wrap_value(marked.value.clone(), ty),
                }
            }
            Value::Function(function) => View::Callable(Callable {
                program: self.program.clone(),
                function,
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
    /// The value `none`.
    None,
    /// A range.
    Range(Range),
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
    program: Program,
    function: gcsl2_runtime::Function,
}

impl fmt::Debug for Callable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Callable")
            .field(&self.function.name())
            .finish()
    }
}

impl Callable {
    /// The definition that made this callable, if it comes from a declaration.
    pub fn definition(&self) -> Option<Definition> {
        let body = self.function.body();
        let place = self.program.0.graph.program().body(body).definition()?;
        let identity = self
            .program
            .0
            .identities
            .lock()
            .expect("identity calculation did not panic")
            .body(body.0, body.1);
        let path = self
            .program
            .0
            .paths
            .get(&place.file)
            .map_or(Path::new(""), PathBuf::as_path);
        Some(Definition {
            kind: Arc::from("fn"),
            name: Arc::from(self.function.name()),
            directory: path.parent().unwrap_or(Path::new("")).to_path_buf(),
            place,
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
    /// The identity of its code.
    identity: Identity,
}

impl Definition {
    /// The identity of the definition's code.
    pub fn identity(&self) -> &Identity {
        &self.identity
    }
}
