//! Finite floating-point numbers.

use std::fmt;

use crate::error::ArithError;

/// A 64-bit IEEE floating-point number that is always finite.
///
/// Arithmetic that would give infinity or NaN is an error instead, so every
/// float compares equal to itself, floats are totally ordered, and no
/// infinity or NaN travels silently through a program.
#[derive(Clone, Copy, PartialEq, PartialOrd)]
pub struct Float(f64);

#[allow(
    clippy::should_implement_trait,
    reason = "the operations can fail, so they cannot be the operator traits"
)]
impl Float {
    /// `value` as a float, if it is finite.
    pub fn new(value: f64) -> Option<Float> {
        value.is_finite().then_some(Float(value))
    }

    /// The underlying `f64`.
    pub fn get(self) -> f64 {
        self.0
    }

    fn finite(value: f64) -> Result<Float, ArithError> {
        Float::new(value).ok_or(ArithError::FloatOverflow)
    }

    /// `-self`.
    #[must_use]
    pub fn neg(self) -> Float {
        Float(-self.0)
    }

    /// `self + other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::FloatOverflow`].
    pub fn add(self, other: Float) -> Result<Float, ArithError> {
        Float::finite(self.0 + other.0)
    }

    /// `self - other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::FloatOverflow`].
    pub fn sub(self, other: Float) -> Result<Float, ArithError> {
        Float::finite(self.0 - other.0)
    }

    /// `self * other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::FloatOverflow`].
    pub fn mul(self, other: Float) -> Result<Float, ArithError> {
        Float::finite(self.0 * other.0)
    }

    /// `self / other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::DivisionByZero`] or [`ArithError::FloatOverflow`].
    pub fn div(self, other: Float) -> Result<Float, ArithError> {
        if other.0 == 0.0 {
            return Err(ArithError::DivisionByZero);
        }
        Float::finite(self.0 / other.0)
    }

    /// `self // other` and `self % other`: the quotient rounded towards
    /// negative infinity, and the remainder, which has the sign of `other`.
    ///
    /// This follows CPython's `float_divmod`, so results match Python's to
    /// the bit, signed zeros included.
    fn div_mod(self, other: Float) -> Result<(f64, f64), ArithError> {
        let (x, y) = (self.0, other.0);
        if y == 0.0 {
            return Err(ArithError::DivisionByZero);
        }
        let mut remainder = x % y;
        // `x - remainder` is a multiple of `y`, so this division is exact up
        // to rounding of the result.
        let mut quotient = (x - remainder) / y;
        if remainder == 0.0 {
            remainder = 0f64.copysign(y);
        } else if (y < 0.0) != (remainder < 0.0) {
            remainder += y;
            quotient -= 1.0;
        }
        let floored = if quotient == 0.0 {
            0f64.copysign(x / y)
        } else {
            let mut floored = quotient.floor();
            if quotient - floored > 0.5 {
                floored += 1.0;
            }
            floored
        };
        Ok((floored, remainder))
    }

    /// `self // other`: the quotient, rounded towards negative infinity.
    ///
    /// # Errors
    ///
    /// [`ArithError::DivisionByZero`] or [`ArithError::FloatOverflow`].
    pub fn floor_div(self, other: Float) -> Result<Float, ArithError> {
        Float::finite(self.div_mod(other)?.0)
    }

    /// `self % other`: the remainder of floor division, which has the sign
    /// of `other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::DivisionByZero`].
    pub fn rem(self, other: Float) -> Result<Float, ArithError> {
        Float::finite(self.div_mod(other)?.1)
    }

    /// `self ** exponent`.
    ///
    /// # Errors
    ///
    /// [`ArithError::ZeroToNegativePower`],
    /// [`ArithError::NegativeToFractionalPower`] or
    /// [`ArithError::FloatOverflow`].
    pub fn pow(self, exponent: Float) -> Result<Float, ArithError> {
        let (x, y) = (self.0, exponent.0);
        if x == 0.0 && y < 0.0 {
            return Err(ArithError::ZeroToNegativePower);
        }
        if x < 0.0 && y.fract() != 0.0 {
            return Err(ArithError::NegativeToFractionalPower);
        }
        Float::finite(x.powf(y))
    }
}

impl fmt::Display for Float {
    /// The shortest decimal text that reads back as the same float. Whole
    /// numbers keep a `.0`, and very large or small ones use an exponent,
    /// as in `1e16` and `1e-5`: either way, the text is a float literal.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

impl fmt::Debug for Float {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn float(value: f64) -> Float {
        Float::new(value).unwrap()
    }

    /// Bit-for-bit, so that signed zeros are told apart.
    fn same(actual: Result<Float, ArithError>, expected: f64) {
        let actual = actual.unwrap().get();
        assert_eq!(
            actual.to_bits(),
            expected.to_bits(),
            "{actual:?} is not {expected:?}"
        );
    }

    #[test]
    fn floor_division_and_remainder_match_python() {
        // Expected values are Python's.
        let cases = [
            (-7.0, 2.0, -4.0, 1.0),
            (7.0, -2.0, -4.0, -1.0),
            (-0.5, 1.0, -1.0, 0.5),
            (0.5, -1.0, -1.0, -0.5),
            (-0.0, 1.0, -0.0, 0.0),
            (0.0, -1.0, -0.0, -0.0),
            (7.5, 2.0, 3.0, 1.5),
        ];
        for (x, y, quotient, remainder) in cases {
            same(float(x).floor_div(float(y)), quotient);
            same(float(x).rem(float(y)), remainder);
        }
    }

    #[test]
    fn results_are_always_finite() {
        let max = float(f64::MAX);
        assert_eq!(max.mul(float(2.0)), Err(ArithError::FloatOverflow));
        assert_eq!(max.add(max), Err(ArithError::FloatOverflow));
        assert_eq!(float(1.0).div(float(0.0)), Err(ArithError::DivisionByZero));
        assert_eq!(float(1.0).div(float(-0.0)), Err(ArithError::DivisionByZero));
        assert_eq!(float(1.0).rem(float(0.0)), Err(ArithError::DivisionByZero));
        assert_eq!(
            float(1e308).floor_div(float(1e-308)),
            Err(ArithError::FloatOverflow)
        );
        assert_eq!(
            float(10.0).pow(float(400.0)),
            Err(ArithError::FloatOverflow)
        );
        assert!(Float::new(f64::NAN).is_none());
        assert!(Float::new(f64::INFINITY).is_none());
    }

    #[test]
    fn powers() {
        same(float(2.0).pow(float(-1.0)), 0.5);
        same(float(0.0).pow(float(0.0)), 1.0);
        same(float(-8.0).pow(float(3.0)), -512.0);
        assert_eq!(
            float(0.0).pow(float(-1.0)),
            Err(ArithError::ZeroToNegativePower)
        );
        assert_eq!(
            float(-8.0).pow(float(0.5)),
            Err(ArithError::NegativeToFractionalPower)
        );
    }

    #[test]
    fn display_reads_back_as_a_float_literal() {
        let cases = [
            (1.0, "1.0"),
            (0.1, "0.1"),
            (-1.5, "-1.5"),
            (1e16, "1e16"),
            (1e-5, "1e-5"),
            (123_456.789, "123456.789"),
            (1.0 / 3.0, "0.3333333333333333"),
        ];
        for (value, text) in cases {
            assert_eq!(float(value).to_string(), text);
        }
    }
}
