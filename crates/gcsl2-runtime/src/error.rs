//! Errors raised while evaluating.

use gcsl2_diagnostics::{Diagnostic, Span};

use crate::int::MAX_INT_BITS;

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

/// An error raised while evaluating, and where.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct EvalError {
    /// What went wrong.
    pub kind: ArithError,
    /// The part of the program most responsible: the zero divisor, the
    /// negative exponent, or the operation whose result did not fit.
    pub span: Span,
}

impl EvalError {
    /// The error as a diagnostic.
    pub fn to_diagnostic(&self) -> Diagnostic {
        let error = |message: &str, label: &str| {
            Diagnostic::error(message, self.span).with_primary_label(label)
        };
        match self.kind {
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
