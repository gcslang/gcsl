//! Errors raised while evaluating.

use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, Span};

use crate::int::{Int, MAX_INT_BITS};
use crate::value::Range;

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
    /// A value needed itself to be computed.
    DependsOnItself,
    /// Calls nested deeper than [`MAX_CALL_DEPTH`](crate::MAX_CALL_DEPTH)
    /// allows, as a function that calls itself without end does.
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
    /// A slice's range reached past either end of a list or string, or
    /// ended before it started.
    SliceOutOfRange {
        /// The range, as written.
        range: Range,
        /// What was sliced.
        sequence: Sequence,
        /// Its length.
        len: usize,
    },
}

impl From<ArithError> for ErrorKind {
    fn from(error: ArithError) -> Self {
        ErrorKind::Arith(error)
    }
}

/// An error raised while evaluating, and where.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EvalError {
    /// What went wrong.
    pub kind: ErrorKind,
    /// The part of the program most responsible: the zero divisor, the
    /// negative exponent, the index out of range, or the operation whose
    /// result did not fit.
    pub span: Span,
}

impl EvalError {
    /// The error as a diagnostic.
    pub fn to_diagnostic(&self) -> Diagnostic {
        let error = |message: &str, label: &str| {
            Diagnostic::error(message, self.span).with_primary_label(label)
        };
        let arith = match &self.kind {
            ErrorKind::Arith(arith) => *arith,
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
            ErrorKind::SliceOutOfRange {
                range,
                sequence,
                len,
            } => {
                return error(
                    "this slice is out of range",
                    &format!("this is `{range}`, but {}", sequence.describe(*len)),
                )
                .with_note(
                    "a slice must start and end within what it slices, and not end before it starts",
                );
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
