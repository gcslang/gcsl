//! Errors raised while evaluating.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};

use crate::int::{Int, MAX_INT_BITS};
use crate::lazy::Lazy;
use crate::value::{FieldName, Mark, MarkId, Marked, Object, Shape, Value};

/// What went wrong in an arithmetic operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ArithError {
    /// Division, floor division or remainder by zero.
    DivisionByZero,
    /// An integer result would be larger than [`MAX_INT_BITS`] allows.
    IntTooLarge,
    /// A float result would be infinite.
    FloatOverflow,
    /// An integer is too large to convert to a float.
    IntTooLargeForFloat,
    /// An integer raised to a negative power.
    NegativeIntExponent,
    /// Zero raised to a negative power.
    ZeroToNegativePower,
    /// A negative float raised to a power that is not a whole number.
    NegativeToFractionalPower,
}

/// What kind of thing a sequence is, as errors about it say.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Sequence {
    /// A list, of items.
    List,
    /// A string, of characters.
    String,
}

impl Sequence {
    /// What it is, as `Error::IndexOutOfRange` says.
    fn name(self) -> &'static str {
        match self {
            Sequence::List => "list",
            Sequence::String => "string",
        }
    }

    fn describe(self, len: usize) -> String {
        match (self, len) {
            (Sequence::List, 1) => "the list has 1 item".to_owned(),
            (Sequence::List, len) => format!("the list has {len} items"),
            (Sequence::String, 1) => "the string has 1 character".to_owned(),
            (Sequence::String, len) => format!("the string has {len} characters"),
        }
    }
}

/// What went wrong while evaluating.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ErrorKind {
    /// The program requested an exit. Only the command itself exits.
    Exit(u8),
    /// A value needed itself to be computed.
    DependsOnItself,
    /// Calls nested deeper than [`MAX_CALL_DEPTH`](crate::MAX_CALL_DEPTH)
    /// allows, as a function that calls itself without end does. An abort.
    CallTooDeep,
    /// An arithmetic operation failed.
    Arith(ArithError),
    /// An index was past either end of a list or string.
    IndexOutOfRange {
        /// The index, as written.
        index: Int,
        /// What was indexed.
        sequence: Sequence,
        /// Its length.
        len: usize,
    },
    /// A list pattern was given a list of the wrong length.
    PatternLength {
        /// How many items it names.
        wanted: usize,
        /// Whether it takes the items left, so that it takes at least
        /// `wanted`.
        rest: bool,
        /// How many the list has.
        len: usize,
    },
    /// An object was given two fields with one key, which the checker
    /// could not see because a key was computed.
    DuplicateKey {
        /// The key, as it is written.
        key: Arc<str>,
    },
    /// A method that takes a value of its own type, `This`, was given one
    /// of another type: a call found the method while the program ran,
    /// from the type of the value it was called on, and that value's type
    /// and the argument's differ.
    WrongThis {
        /// The method, as in `Ordered.compare`.
        method: Arc<str>,
        /// The type the argument had to be of.
        expected: Arc<str>,
    },
    /// Comparing two values of a type that says what it is compared by
    /// compared what its `equalBy()` gave, which led back to a value of a
    /// type whose `equalBy()` was being compared, without end.
    EqualityLoop {
        /// The type, as it is shown.
        name: Arc<str>,
    },
    /// An object was read through a key it does not have.
    KeyNotFound {
        /// The key, as it is written.
        key: Arc<str>,
    },
    /// The language was given a value it cannot work with: `parameter`
    /// says which, and `reason` why. `Error::InvalidArgument`.
    InvalidArgument {
        /// What was given it.
        parameter: Arc<str>,
        /// Why it cannot be used.
        reason: Arc<str>,
    },
    /// A slice's range reached past either end of a list or string, or
    /// ended before it started.
    SliceOutOfRange {
        /// The range, as written.
        range: Box<crate::SteppedRange>,
        /// What was sliced.
        sequence: Sequence,
        /// Its length.
        len: usize,
    },
    /// An error the program threw, which its value describes.
    Thrown,
    /// An abort written in the program, with its text if the reason is a
    /// string. An error reason is carried by the failure.
    Aborted(Option<Arc<str>>),
    /// A host answered a call of an operation as its declaration does not
    /// allow: with a value not of the type it gives, or an error it does
    /// not throw. An abort.
    BrokeDeclaration {
        /// The operation, as a host binds it.
        operation: Arc<str>,
        /// The host's answer, in its debug form, shortened if it is long.
        answer: Arc<String>,
        /// What the declaration allows: the type it gives, or the errors
        /// it throws, `None` if it throws none.
        allowed: Option<Arc<str>>,
        /// Whether the answer was an error.
        error: bool,
    },
    /// A call of an operation that no host performs. An abort.
    NoHost {
        /// The operation, as a host binds it.
        operation: Arc<str>,
    },
    /// A host tried to use a value or failure from another program.
    ForeignValue,
    /// A host could not call a value with the arguments it supplied.
    HostCall(Arc<str>),
    /// A host's binding could not convert an argument of a call to the
    /// Rust type it takes, though the argument is of its declared type, as
    /// an `Int` too large for an `i64`; and the operation does not declare
    /// that it throws `Error::InvalidArgument`, which would otherwise be
    /// thrown. An abort.
    ArgumentNotTaken(Box<ArgumentNotTaken>),
}

/// An argument a host's binding could not convert: see
/// [`ErrorKind::ArgumentNotTaken`]. Boxed, so that every failure is not
/// made larger by it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ArgumentNotTaken {
    /// The operation, as a host binds it.
    pub operation: Arc<str>,
    /// The parameter's declared name.
    pub parameter: Arc<str>,
    /// Its position, from 1, a method's `this` first.
    pub position: usize,
    /// What the binding's conversion expected.
    pub reason: Arc<str>,
}

impl ErrorKind {
    pub(crate) fn string_too_large() -> Self {
        Self::Aborted(Some("the resulting string is too large".into()))
    }

    /// Whether it is an abort: a failure no `catch` can catch, because an
    /// program aborted, an evaluation passed a limit on what it can use,
    /// or its host broke the contract.
    pub fn is_abort(&self) -> bool {
        matches!(
            self,
            ErrorKind::Exit(_)
                | ErrorKind::Aborted(_)
                | ErrorKind::CallTooDeep
                | ErrorKind::Arith(ArithError::IntTooLarge)
                | ErrorKind::BrokeDeclaration { .. }
                | ErrorKind::NoHost { .. }
                | ErrorKind::ForeignValue
                | ErrorKind::HostCall(_)
                | ErrorKind::ArgumentNotTaken(_)
        )
    }

    /// The member of `Error` this failure is, as a value: a value of the
    /// enum declared with the number `family`. `None` for an abort, and
    /// for an error the program threw, which has its value already.
    pub fn to_value(&self, family: u64) -> Option<Value> {
        let int = |value: usize| {
            Value::Int(Int::from(
                i64::try_from(value).expect("lengths are shorter than 2 ** 63"),
            ))
        };
        let text = |text: &str| Value::String(text.into());
        let (name, fields): (&str, Vec<(&str, Value)>) = match self {
            ErrorKind::Exit(_)
            | ErrorKind::CallTooDeep
            | ErrorKind::Thrown
            | ErrorKind::Aborted(_)
            | ErrorKind::BrokeDeclaration { .. }
            | ErrorKind::NoHost { .. }
            | ErrorKind::ForeignValue
            | ErrorKind::HostCall(_)
            | ErrorKind::ArgumentNotTaken(_) => return None,
            ErrorKind::Arith(ArithError::IntTooLarge) => return None,
            ErrorKind::DependsOnItself => ("DependsOnItself", Vec::new()),
            ErrorKind::Arith(ArithError::DivisionByZero) => ("DivisionByZero", Vec::new()),
            ErrorKind::Arith(ArithError::NegativeIntExponent) => ("NegativeExponent", Vec::new()),
            ErrorKind::Arith(arith) => ("NotFinite", vec![("reason", text(not_finite(*arith)))]),
            ErrorKind::IndexOutOfRange {
                index,
                sequence,
                len,
            } => (
                "IndexOutOfRange",
                vec![
                    ("index", Value::Int(index.clone())),
                    ("length", int(*len)),
                    ("sequence", text(sequence.name())),
                ],
            ),
            ErrorKind::SliceOutOfRange {
                range,
                sequence,
                len,
            } => (
                "SliceOutOfRange",
                vec![
                    ("range", (**range).clone().into_value()),
                    ("length", int(*len)),
                    ("sequence", text(sequence.name())),
                ],
            ),
            ErrorKind::PatternLength { wanted, rest, len } => (
                "PatternLength",
                vec![
                    ("wanted", int(*wanted)),
                    ("atLeast", Value::Bool(*rest)),
                    ("length", int(*len)),
                ],
            ),
            ErrorKind::DuplicateKey { key } => ("DuplicateKey", vec![("key", text(key))]),
            ErrorKind::WrongThis { method, expected } => (
                "WrongThis",
                vec![("method", text(method)), ("expected", text(expected))],
            ),
            ErrorKind::EqualityLoop { name } => ("EqualityLoop", vec![("name", text(name))]),
            ErrorKind::KeyNotFound { key } => ("KeyNotFound", vec![("key", text(key))]),
            ErrorKind::InvalidArgument { parameter, reason } => (
                "InvalidArgument",
                vec![("parameter", text(parameter)), ("reason", text(reason))],
            ),
        };
        Some(error_member(family, name, fields))
    }
}

/// Why a float would not be finite, as `Error::NotFinite` says.
fn not_finite(error: ArithError) -> &'static str {
    match error {
        ArithError::ZeroToNegativePower => "zero raised to a negative power is infinite",
        ArithError::NegativeToFractionalPower => {
            "a negative number raised to a fractional power has no real value"
        }
        ArithError::IntTooLargeForFloat => "the integer is too large to convert to a float",
        _ => "the result would be infinite",
    }
}

/// The member `name` of the enum declared with the number `family`, with
/// `fields`.
pub(crate) fn error_member(family: u64, name: &str, fields: Vec<(&str, Value)>) -> Value {
    let (names, values): (Vec<FieldName>, Vec<Lazy>) = fields
        .into_iter()
        .map(|(field, value)| {
            let field: Arc<str> = field.into();
            (FieldName::named(field.clone(), field), Lazy::done(value))
        })
        .unzip();
    let payload = Value::Object(Object::new(
        Arc::new(Shape::new(names)),
        values.into_boxed_slice(),
    ));
    Value::Marked(Arc::new(Marked::new(
        Mark {
            id: MarkId::Member {
                family,
                name: name.into(),
            },
            shown: format!("Error::{name}").into(),
        },
        payload,
        None,
    )))
}

impl From<ArithError> for ErrorKind {
    fn from(error: ArithError) -> Self {
        ErrorKind::Arith(error)
    }
}

/// A step of a failure's trace: a value whose computation needed what
/// failed, or a call whose result did.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TraceStep {
    /// The code computing a value, which needed it.
    Value(Span),
    /// A call, whose body needed it.
    Call(Span),
    /// A call whose definition and call site are both known.
    DefinedCall {
        /// The site of the call.
        place: Span,
        /// The definition actually invoked at that site.
        definition: Span,
    },
}

impl TraceStep {
    /// Where the step is.
    pub fn span(&self) -> Span {
        match self {
            TraceStep::Value(span)
            | TraceStep::Call(span)
            | TraceStep::DefinedCall { place: span, .. } => *span,
        }
    }
}

/// An error raised while evaluating, and where: a failure, which a
/// `catch` can catch, or an abort, which nothing can.
#[derive(Clone, Debug)]
pub struct EvalError {
    /// What went wrong.
    pub kind: ErrorKind,
    /// The part of the program most responsible: the zero divisor, the
    /// negative exponent, the index out of range, the operation whose
    /// result did not fit, or the `throw`.
    pub span: Span,
    /// The error as a value, a member of `Error`, if there is one.
    pub error: Option<Box<Value>>,
    /// What needed the value that failed, in order: each step needed the
    /// one before.
    pub trace: Vec<TraceStep>,
    /// The error this one was thrown from, with `from`.
    pub cause: Option<Arc<EvalError>>,
    /// Additional failures during block cleanup, in occurrence order.
    pub secondary: Option<Arc<Vec<EvalError>>>,
    /// The call whose callable argument produced this failure.
    pub argument_of: Option<crate::CallId>,
}

impl PartialEq for EvalError {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind && self.span == other.span
    }
}

impl EvalError {
    /// A failure of the language's own, at `span`, before anything has
    /// needed it.
    pub fn new(kind: ErrorKind, span: Span) -> Self {
        Self {
            kind,
            span,
            error: None,
            trace: Vec::new(),
            cause: None,
            secondary: None,
            argument_of: None,
        }
    }

    pub(crate) fn also(&mut self, mut error: EvalError) {
        let extra = error.secondary.take();
        let errors = Arc::make_mut(self.secondary.get_or_insert_with(Arc::default));
        errors.push(error);
        if let Some(more) = extra {
            errors.extend(Arc::unwrap_or_clone(more));
        }
    }

    /// Whether this is an abort, which nothing can catch.
    pub fn is_abort(&self) -> bool {
        self.kind.is_abort()
    }

    /// The original failure if a caught error was used as the reason for
    /// an abort.
    pub fn aborted_from(&self) -> Option<&EvalError> {
        match (&self.kind, self.error.as_deref()) {
            (ErrorKind::Aborted(None), Some(Value::Marked(marked))) => marked.thrown.as_deref(),
            _ => None,
        }
    }

    /// The error as a diagnostic, with its trace and the errors it was
    /// thrown from. `message` gives the message of an error the program
    /// threw, as its `message()` method does; the language's own failures
    /// have messages of their own.
    pub fn to_diagnostic_with(&self, message: &dyn Fn(&EvalError) -> String) -> Diagnostic {
        let mut diagnostic = self.own_diagnostic(message);

        for step in &self.trace {
            let text = match step {
                TraceStep::Value(_) => "needed by this",
                TraceStep::Call(_) | TraceStep::DefinedCall { .. } => "in this call",
            };
            diagnostic = diagnostic.with_related(step.span(), text);
        }
        for other in self.secondary.iter().flat_map(|errors| errors.iter()) {
            diagnostic = diagnostic.with_related(
                other.span,
                format!(
                    "another failure on leaving the block: {}",
                    other.message(message)
                ),
            );
        }
        let mut cause = self.cause.as_deref();
        while let Some(error) = cause {
            diagnostic = diagnostic.with_related(
                error.span,
                format!("it was thrown from this error: {}", error.message(message)),
            );
            cause = error.cause.as_deref();
        }
        diagnostic
    }

    /// The error's message: its `message()`, as `message` gives it, for
    /// one the program threw, or the language's for its own failures.
    pub fn message(&self, message: &dyn Fn(&EvalError) -> String) -> String {
        match self.kind {
            ErrorKind::Thrown => message(self),
            _ => self.own_diagnostic(message).message,
        }
    }

    /// The error as a diagnostic, without its trace: see
    /// [`to_diagnostic_with`](Self::to_diagnostic_with).
    pub fn to_diagnostic(&self) -> Diagnostic {
        self.to_diagnostic_with(&|error| match &error.error {
            Some(value) => value.to_string(),
            None => "an error".to_owned(),
        })
    }

    fn own_diagnostic(&self, message: &dyn Fn(&EvalError) -> String) -> Diagnostic {
        let error = |message: &str, label: &str| {
            Diagnostic::error(message, self.span).with_primary_label(label)
        };
        let arith = match &self.kind {
            ErrorKind::Exit(status) => {
                return error(
                    &format!("the program exited with status {status}"),
                    "exit requested here",
                );
            }
            ErrorKind::Arith(arith) => *arith,
            ErrorKind::Thrown => {
                return Diagnostic::error(message(self), self.span)
                    .with_primary_label("this was thrown, and nothing caught it");
            }
            ErrorKind::Aborted(text) => {
                return Diagnostic::error(
                    text.as_ref()
                        .map_or_else(|| message(self), ToString::to_string),
                    self.span,
                )
                .with_primary_label("this aborted the evaluation");
            }
            ErrorKind::DependsOnItself => {
                return error(
                    "this value depends on itself",
                    "computing this needs this value",
                )
                .with_note(
                    "a function that reads a binding can be called while that binding is computed",
                );
            }
            ErrorKind::DuplicateKey { key } => {
                return error(
                    &format!("this object would have the key `{key}` twice"),
                    "this key is computed here",
                )
                .with_note("an object can have one field with each key");
            }
            ErrorKind::CallTooDeep => {
                return error(
                    "calls are nested too deeply",
                    &format!("this call is {} calls deep", crate::eval::MAX_CALL_DEPTH),
                )
                .with_note("a function that calls itself must stop calling itself at some point");
            }
            ErrorKind::IndexOutOfRange {
                index,
                sequence,
                len,
            } => {
                return error(
                    "this index is out of range",
                    &format!("this is {index}, but {}", sequence.describe(*len)),
                )
                .with_note("a negative index counts from the end, so `-1` is the last");
            }
            ErrorKind::PatternLength { wanted, rest, len } => {
                let takes = match (rest, wanted) {
                    (false, 1) => "1 item".to_owned(),
                    (false, wanted) => format!("{wanted} items"),
                    (true, 1) => "at least 1 item".to_owned(),
                    (true, wanted) => format!("at least {wanted} items"),
                };
                let mut diagnostic = error(
                    "this pattern does not fit the list",
                    &format!("this takes {takes}, but {}", Sequence::List.describe(*len)),
                );
                if !rest {
                    diagnostic = diagnostic.with_help(
                        "to take the items left as a list, end the pattern with `...rest`",
                    );
                }
                return diagnostic;
            }
            ErrorKind::WrongThis { method, expected } => {
                return error(
                    &format!("`{method}` was given a value of another type"),
                    &format!("this call found the method for `{expected}`, which takes another `{expected}`"),
                )
                .with_note(
                    "a method that takes `This` takes a value of the type of the value it is called on",
                );
            }
            ErrorKind::EqualityLoop { name } => {
                return error(
                    &format!("comparing two values of `{name}` led back to a value of `{name}`"),
                    &format!("`{name}`'s `equalBy()` gives a value that holds another `{name}`, whose `equalBy()` would be compared in turn, without end"),
                )
                .with_help("give `equalBy()` the parts the values are compared by, without a value of the type itself");
            }
            ErrorKind::KeyNotFound { key } => {
                return error(
                    &format!("this object has no field `{key}`"),
                    "this key is looked for here",
                )
                .with_help("`get(key)` gives `none` for a key that is not there");
            }
            ErrorKind::InvalidArgument { parameter, reason } => {
                return error(reason, "found here").with_note(format!(
                    "this is `Error::InvalidArgument`, for `{parameter}`"
                ));
            }
            ErrorKind::SliceOutOfRange {
                range,
                sequence,
                len,
            } => {
                return error(
                    "this slice is out of range",
                    &format!("this is `{range}`, but {}", sequence.describe(*len)),
                )
                .with_note(if range.by().is_negative() {
                    "a slice with a negative step must start and end within what it slices, and not end after it starts"
                } else {
                    "a slice must start and end within what it slices, and not end before it starts"
                });
            }
            ErrorKind::BrokeDeclaration {
                operation,
                answer,
                allowed,
                error: answered_error,
            } => {
                let label = match (answered_error, allowed) {
                    (false, Some(ty)) => {
                        format!(
                            "this call was answered with `{answer}`, which is not of the type `{ty}`"
                        )
                    }
                    (true, Some(errors)) => format!(
                        "this call was answered with the error `{answer}`, which is not one of `{errors}`"
                    ),
                    (true, None) => format!(
                        "this call was answered with the error `{answer}`, but `{operation}` throws nothing"
                    ),
                    (false, None) => format!("this call was answered with `{answer}`"),
                };
                return error(
                    &format!("the host broke the declaration of `{operation}`"),
                    &label,
                )
                .with_note("a host must answer an operation as its `extern fn` declares it");
            }
            ErrorKind::NoHost { operation } => {
                return error(&format!("no host performs `{operation}`"), "this calls it");
            }
            ErrorKind::ForeignValue => {
                return error(
                    "a host used a value from another program",
                    "while evaluating this",
                );
            }
            ErrorKind::HostCall(detail) => {
                return error("the host could not call this value", detail);
            }
            ErrorKind::ArgumentNotTaken(argument) => {
                let ArgumentNotTaken {
                    operation,
                    parameter,
                    position,
                    reason,
                } = &**argument;
                return error(
                    &format!("the host cannot take argument {position} of `{operation}`"),
                    &format!("`{parameter}` is given a value the host cannot convert: {reason}"),
                )
                .with_note(
                    "the value is of the declared type, but the host's binding takes a narrower one",
                )
                .with_help(format!(
                    "declare `{operation}` with `throws Error::InvalidArgument` to throw an error a `try` can catch"
                ));
            }
        };
        match arith {
            ArithError::DivisionByZero => error("division by zero", "this is zero"),
            ArithError::IntTooLarge => error(
                "this integer would be too large",
                &format!("the result would have more than {MAX_INT_BITS} bits"),
            )
            .with_note("integers are limited in size, so that one operation cannot exhaust memory"),
            ArithError::FloatOverflow => error(
                "this float would be too large",
                "the result would be infinite",
            )
            .with_note("a float is always finite: arithmetic that would give infinity is an error"),
            ArithError::IntTooLargeForFloat => error(
                "this integer is too large to convert to a float",
                "this is used in arithmetic with a float",
            ),
            ArithError::NegativeIntExponent => error(
                "an integer cannot be raised to a negative power",
                "this is negative",
            )
            .with_help("the result is a fraction: raise a float instead, as in `2.0 ** -1`"),
            ArithError::ZeroToNegativePower => error(
                "zero cannot be raised to a negative power",
                "this raises zero to a negative power",
            ),
            ArithError::NegativeToFractionalPower => error(
                "a negative number raised to a fractional power has no real value",
                "this raises a negative number to a fractional power",
            ),
        }
    }
}
