//! Integers of any size.

use std::cmp::Ordering;
use std::fmt;
use std::sync::Arc;

use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::Ratio;
use num_traits::{FromPrimitive, Signed, ToPrimitive};

use crate::error::ArithError;

/// The most bits an integer may have, sign aside.
///
/// Integers are exact and grow as needed, but one operation, such as
/// `2 ** 10 ** 9`, could otherwise take all of memory and hours of time. A
/// million bits is about 315 000 decimal digits: far more than any program
/// GCSL is meant for needs, and small enough that every operation on such
/// numbers, including printing them, stays fast.
pub const MAX_INT_BITS: u64 = 1 << 20;

/// Integers up to this size convert to `f64` exactly.
const MAX_EXACT_F64_INT: i64 = 1 << f64::MANTISSA_DIGITS;

/// An integer of any size, up to [`MAX_INT_BITS`].
///
/// Small integers are held inline; larger ones share their digits, so that
/// cloning is cheap and values can be shared between threads.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Int(Repr);

/// Invariant: `Big` holds only values that do not fit in an `i64`, so each
/// value has one representation and derived equality is correct.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Repr {
    Small(i64),
    Big(Arc<BigInt>),
}

impl From<i64> for Int {
    fn from(value: i64) -> Self {
        Int(Repr::Small(value))
    }
}

#[allow(
    clippy::should_implement_trait,
    reason = "the operations can fail, so they cannot be the operator traits"
)]
impl Int {
    pub(crate) const ONE: Self = Self(Repr::Small(1));

    /// The integer a finite float with no fractional part is.
    pub fn from_integral_f64(value: f64) -> Int {
        debug_assert!(
            value.is_finite() && value.fract() == 0.0,
            "an integral float"
        );
        #[allow(clippy::cast_possible_truncation, reason = "the range is checked")]
        if value.abs() < 9.0e18 {
            return Int(Repr::Small(value as i64));
        }
        let big = BigInt::from_f64(value).expect("a finite float is an integer");
        Int::from_big(big).expect("a finite float fits the integer size limit")
    }

    /// The integer, if it fits in an `i64`.
    pub fn to_i64(&self) -> Option<i64> {
        match &self.0 {
            Repr::Small(value) => Some(*value),
            // `Big` holds only values that do not fit.
            Repr::Big(_) => None,
        }
    }

    /// Reads `digits` in `radix`.
    ///
    /// # Errors
    ///
    /// [`ArithError::IntTooLarge`] if the value has more than
    /// [`MAX_INT_BITS`] bits.
    ///
    /// # Panics
    ///
    /// If `digits` is empty or holds a character that is not a digit in
    /// `radix`; literals are checked before they are read.
    pub fn from_digits(digits: &str, radix: u32) -> Result<Int, ArithError> {
        let big = BigInt::parse_bytes(digits.as_bytes(), radix).expect("digits were checked");
        Int::from_big(big)
    }

    pub(crate) fn from_big(big: BigInt) -> Result<Int, ArithError> {
        if let Some(small) = big.to_i64() {
            return Ok(Int(Repr::Small(small)));
        }
        if big.bits() > MAX_INT_BITS {
            return Err(ArithError::IntTooLarge);
        }
        Ok(Int(Repr::Big(Arc::new(big))))
    }

    pub(crate) fn to_big(&self) -> BigInt {
        match &self.0 {
            Repr::Small(value) => BigInt::from(*value),
            Repr::Big(big) => (**big).clone(),
        }
    }

    /// How many bits the value needs, sign aside.
    pub(crate) fn bits(&self) -> u64 {
        match &self.0 {
            Repr::Small(value) => u64::from(64 - value.unsigned_abs().leading_zeros()),
            Repr::Big(big) => big.bits(),
        }
    }

    pub(crate) fn is_zero(&self) -> bool {
        matches!(self.0, Repr::Small(0))
    }

    pub(crate) fn is_negative(&self) -> bool {
        match &self.0 {
            Repr::Small(value) => *value < 0,
            Repr::Big(big) => big.is_negative(),
        }
    }

    /// `-self`.
    pub fn neg(&self) -> Int {
        match &self.0 {
            Repr::Small(value) => match value.checked_neg() {
                Some(negated) => Int(Repr::Small(negated)),
                None => Int(Repr::Big(Arc::new(-BigInt::from(*value)))),
            },
            Repr::Big(big) => Int::from_big(-(**big).clone()).expect("negation keeps the size"),
        }
    }

    /// `self + other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::IntTooLarge`].
    pub fn add(&self, other: &Int) -> Result<Int, ArithError> {
        if let (Repr::Small(a), Repr::Small(b)) = (&self.0, &other.0)
            && let Some(sum) = a.checked_add(*b)
        {
            return Ok(Int(Repr::Small(sum)));
        }
        Int::from_big(self.to_big() + other.to_big())
    }

    /// `self - other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::IntTooLarge`].
    pub fn sub(&self, other: &Int) -> Result<Int, ArithError> {
        if let (Repr::Small(a), Repr::Small(b)) = (&self.0, &other.0)
            && let Some(difference) = a.checked_sub(*b)
        {
            return Ok(Int(Repr::Small(difference)));
        }
        Int::from_big(self.to_big() - other.to_big())
    }

    /// `self * other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::IntTooLarge`], decided before multiplying.
    pub fn mul(&self, other: &Int) -> Result<Int, ArithError> {
        if let (Repr::Small(a), Repr::Small(b)) = (&self.0, &other.0)
            && let Some(product) = a.checked_mul(*b)
        {
            return Ok(Int(Repr::Small(product)));
        }
        // A product has at least one bit fewer than its operands together.
        if !self.is_zero() && !other.is_zero() && self.bits() + other.bits() - 1 > MAX_INT_BITS {
            return Err(ArithError::IntTooLarge);
        }
        Int::from_big(self.to_big() * other.to_big())
    }

    /// `self // other`: the quotient, rounded towards negative infinity.
    ///
    /// # Errors
    ///
    /// [`ArithError::DivisionByZero`].
    pub fn floor_div(&self, other: &Int) -> Result<Int, ArithError> {
        if other.is_zero() {
            return Err(ArithError::DivisionByZero);
        }
        if let (Repr::Small(a), Repr::Small(b)) = (&self.0, &other.0) {
            // `i64::MIN // -1` overflows; negation handles it.
            if *b == -1 {
                return Ok(self.neg());
            }
            return Ok(Int(Repr::Small(a.div_floor(b))));
        }
        Int::from_big(self.to_big().div_floor(&other.to_big()))
    }

    /// `self % other`: the remainder of floor division, which has the sign
    /// of `other`.
    ///
    /// # Errors
    ///
    /// [`ArithError::DivisionByZero`].
    pub fn rem(&self, other: &Int) -> Result<Int, ArithError> {
        if other.is_zero() {
            return Err(ArithError::DivisionByZero);
        }
        if let (Repr::Small(a), Repr::Small(b)) = (&self.0, &other.0) {
            // `i64::MIN % -1` overflows; any remainder by -1 is zero.
            if *b == -1 {
                return Ok(Int::from(0));
            }
            return Ok(Int(Repr::Small(a.mod_floor(b))));
        }
        Int::from_big(self.to_big().mod_floor(&other.to_big()))
    }

    /// `self ** exponent`.
    ///
    /// # Errors
    ///
    /// [`ArithError::NegativeIntExponent`], or [`ArithError::IntTooLarge`],
    /// decided before computing the power.
    pub fn pow(&self, exponent: &Int) -> Result<Int, ArithError> {
        if exponent.is_negative() {
            return Err(ArithError::NegativeIntExponent);
        }
        // Bases whose powers never grow: any exponent will do.
        if let Repr::Small(base @ (-1..=1)) = self.0 {
            let odd = exponent.rem(&Int::from(2)).expect("2 is not zero") == Int::from(1);
            let value = match base {
                1 => 1,
                0 if exponent.is_zero() => 1,
                0 => 0,
                _ if odd => -1,
                _ => 1,
            };
            return Ok(Int::from(value));
        }
        // Otherwise the result has at least `exponent * (bits - 1) + 1` bits.
        let exponent = match exponent.0 {
            Repr::Small(value) => u64::try_from(value).expect("exponent is not negative"),
            Repr::Big(_) => return Err(ArithError::IntTooLarge),
        };
        let least_bits = exponent.saturating_mul(self.bits() - 1).saturating_add(1);
        if least_bits > MAX_INT_BITS {
            return Err(ArithError::IntTooLarge);
        }
        let exponent = u32::try_from(exponent).expect("bounded by MAX_INT_BITS");
        Int::from_big(num_traits::pow(self.to_big(), exponent as usize))
    }

    /// The nearest `f64`, rounding ties to even.
    ///
    /// # Errors
    ///
    /// [`ArithError::IntTooLargeForFloat`] if that would be infinite.
    pub fn to_f64(&self) -> Result<f64, ArithError> {
        let float = match &self.0 {
            Repr::Small(value) if value.unsigned_abs() <= MAX_EXACT_F64_INT.unsigned_abs() => {
                // Exact, so no rounding happens.
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "the value is exactly representable"
                )]
                let exact = *value as f64;
                exact
            }
            // Correctly rounded: num-bigint keeps a sticky bit when it
            // truncates, so the final rounding is not a double rounding.
            Repr::Small(value) => BigInt::from(*value).to_f64().expect("always some"),
            Repr::Big(big) => big.to_f64().expect("always some"),
        };
        if float.is_finite() {
            Ok(float)
        } else {
            Err(ArithError::IntTooLargeForFloat)
        }
    }

    /// `self / other`, correctly rounded to the nearest `f64`.
    ///
    /// # Errors
    ///
    /// [`ArithError::DivisionByZero`], or [`ArithError::FloatOverflow`] if
    /// the quotient would be infinite.
    pub fn div(&self, other: &Int) -> Result<f64, ArithError> {
        if other.is_zero() {
            return Err(ArithError::DivisionByZero);
        }
        let quotient = match (&self.0, &other.0) {
            // Both exactly representable: one IEEE division, rounded once.
            (Repr::Small(a), Repr::Small(b))
                if a.unsigned_abs() <= MAX_EXACT_F64_INT.unsigned_abs()
                    && b.unsigned_abs() <= MAX_EXACT_F64_INT.unsigned_abs() =>
            {
                #[allow(clippy::cast_precision_loss, reason = "both are exactly representable")]
                let quotient = *a as f64 / *b as f64;
                quotient
            }
            // num-rational rounds the exact quotient once, subnormals
            // included. `new_raw` skips reducing the fraction, which the
            // conversion does not need.
            _ => Ratio::new_raw(self.to_big(), other.to_big())
                .to_f64()
                .expect("not NaN"),
        };
        if quotient.is_finite() {
            Ok(quotient)
        } else {
            Err(ArithError::FloatOverflow)
        }
    }

    /// Compares `self` with the finite float `other` exactly, without
    /// converting either.
    pub fn cmp_f64(&self, other: f64) -> Ordering {
        debug_assert!(other.is_finite(), "floats are finite");
        if let Repr::Small(value) = self.0
            && value.unsigned_abs() <= MAX_EXACT_F64_INT.unsigned_abs()
        {
            #[allow(
                clippy::cast_precision_loss,
                reason = "the value is exactly representable"
            )]
            let exact = value as f64;
            return exact.partial_cmp(&other).expect("both are finite");
        }
        // Compare with the float's whole part, which converts exactly; if
        // they are equal, any fraction makes the float the larger.
        let whole = other.floor();
        let whole_int = BigInt::from_f64(whole).expect("a finite whole float converts");
        match self.to_big().cmp(&whole_int) {
            Ordering::Equal if other > whole => Ordering::Less,
            ordering => ordering,
        }
    }
}

impl Ord for Int {
    fn cmp(&self, other: &Self) -> Ordering {
        match (&self.0, &other.0) {
            (Repr::Small(a), Repr::Small(b)) => a.cmp(b),
            _ => self.to_big().cmp(&other.to_big()),
        }
    }
}

impl PartialOrd for Int {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for Int {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Repr::Small(value) => write!(f, "{value}"),
            Repr::Big(big) => write!(f, "{big}"),
        }
    }
}

impl fmt::Debug for Int {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn int(text: &str) -> Int {
        let (negative, digits) = match text.strip_prefix('-') {
            Some(digits) => (true, digits),
            None => (false, text),
        };
        let value = Int::from_digits(digits, 10).unwrap();
        if negative { value.neg() } else { value }
    }

    fn two_to(power: i64) -> Int {
        Int::from(2).pow(&Int::from(power)).unwrap()
    }

    #[test]
    fn small_arithmetic_overflows_into_big() {
        let max = Int::from(i64::MAX);
        assert_eq!(max.add(&Int::from(1)).unwrap(), int("9223372036854775808"));
        assert_eq!(Int::from(i64::MIN).neg(), int("9223372036854775808"));
        assert_eq!(
            max.mul(&max).unwrap(),
            int("85070591730234615847396907784232501249")
        );
        // Results that fit again are small again.
        assert_eq!(
            max.add(&Int::from(1)).unwrap().sub(&Int::from(1)).unwrap(),
            max
        );
    }

    #[test]
    fn floor_division_and_remainder_follow_the_divisor() {
        let cases = [
            (7, 2, 3, 1),
            (-7, 2, -4, 1),
            (7, -2, -4, -1),
            (-7, -2, 3, -1),
        ];
        for (a, b, quotient, remainder) in cases {
            let (a, b) = (Int::from(a), Int::from(b));
            assert_eq!(a.floor_div(&b).unwrap(), Int::from(quotient), "{a} // {b}");
            assert_eq!(a.rem(&b).unwrap(), Int::from(remainder), "{a} % {b}");
        }
        let min = Int::from(i64::MIN);
        assert_eq!(
            min.floor_div(&Int::from(-1)).unwrap(),
            int("9223372036854775808")
        );
        assert_eq!(min.rem(&Int::from(-1)).unwrap(), Int::from(0));
        let big = two_to(100);
        assert_eq!(
            big.neg().floor_div(&Int::from(3)).unwrap(),
            int("-422550200076076467165567735126")
        );
        assert_eq!(big.neg().rem(&Int::from(3)).unwrap(), Int::from(2));
    }

    #[test]
    fn division_by_zero() {
        let zero = Int::from(0);
        assert_eq!(
            Int::from(1).floor_div(&zero),
            Err(ArithError::DivisionByZero)
        );
        assert_eq!(Int::from(1).rem(&zero), Err(ArithError::DivisionByZero));
        assert_eq!(Int::from(1).div(&zero), Err(ArithError::DivisionByZero));
    }

    #[test]
    fn powers() {
        assert_eq!(two_to(10), Int::from(1024));
        assert_eq!(Int::from(0).pow(&Int::from(0)).unwrap(), Int::from(1));
        assert_eq!(Int::from(-1).pow(&two_to(100)).unwrap(), Int::from(1));
        assert_eq!(
            Int::from(-1)
                .pow(&two_to(100).add(&Int::from(1)).unwrap())
                .unwrap(),
            Int::from(-1)
        );
        assert_eq!(Int::from(0).pow(&two_to(100)).unwrap(), Int::from(0));
        assert_eq!(
            Int::from(2).pow(&Int::from(-1)),
            Err(ArithError::NegativeIntExponent)
        );
    }

    #[test]
    fn size_is_limited() {
        let largest = i64::try_from(MAX_INT_BITS).unwrap() - 1;
        assert!(Int::from(2).pow(&Int::from(largest)).is_ok());
        assert_eq!(
            Int::from(2).pow(&Int::from(largest + 1)),
            Err(ArithError::IntTooLarge)
        );
        assert_eq!(Int::from(2).pow(&two_to(100)), Err(ArithError::IntTooLarge));
        let half = two_to(i64::try_from(MAX_INT_BITS / 2).unwrap());
        assert_eq!(half.mul(&half), Err(ArithError::IntTooLarge));
    }

    #[test]
    fn conversion_to_float_rounds_once() {
        // 2**53 + 1 lies halfway between two floats: ties go to even.
        let tie = two_to(53).add(&Int::from(1)).unwrap();
        assert_eq!(tie.to_f64().unwrap(), 9_007_199_254_740_992.0);
        // 2**53 + 3 rounds up to the even neighbour.
        let up = two_to(53).add(&Int::from(3)).unwrap();
        assert_eq!(up.to_f64().unwrap(), 9_007_199_254_740_996.0);
        assert_eq!(two_to(1023).to_f64().unwrap(), 2f64.powi(1023));
        assert_eq!(two_to(1024).to_f64(), Err(ArithError::IntTooLargeForFloat));
    }

    #[test]
    fn true_division_is_correctly_rounded() {
        assert_eq!(Int::from(1).div(&Int::from(3)).unwrap(), 1.0 / 3.0);
        let tie = two_to(53).add(&Int::from(1)).unwrap();
        assert_eq!(tie.div(&Int::from(1)).unwrap(), 9_007_199_254_740_992.0);
        // Converting both to floats first would round each of these, and
        // the quotient would come out one bit low. The expected value is
        // Python's, whose integer division is also correctly rounded.
        let numerator = int("787721576822610219620515");
        let denominator = int("909336116831614615");
        assert_eq!(numerator.div(&denominator).unwrap(), 866_260.079_460_228_7);
        assert_ne!(
            866_260.079_460_228_7,
            787_721_576_822_610_219_620_515.0 / 909_336_116_831_614_615.0
        );
        // A subnormal quotient.
        assert_eq!(Int::from(1).div(&two_to(1074)).unwrap(), f64::from_bits(1));
        assert_eq!(
            two_to(1100).div(&Int::from(1)),
            Err(ArithError::FloatOverflow)
        );
    }

    #[test]
    fn exact_comparison_with_floats() {
        let above = two_to(53).add(&Int::from(1)).unwrap();
        assert_eq!(above.cmp_f64(9_007_199_254_740_992.0), Ordering::Greater);
        assert_eq!(two_to(1024).cmp_f64(f64::MAX), Ordering::Greater);
        assert_eq!(Int::from(1).cmp_f64(1.0), Ordering::Equal);
        assert_eq!(Int::from(1).cmp_f64(1.5), Ordering::Less);
        assert_eq!(Int::from(-2).cmp_f64(-1.5), Ordering::Less);
        assert_eq!(two_to(60).cmp_f64(2f64.powi(60)), Ordering::Equal);
        assert_eq!(
            two_to(60).neg().cmp_f64(-(2f64.powi(60)) + 256.0),
            Ordering::Less
        );
    }

    #[test]
    fn digits_in_each_radix() {
        assert_eq!(Int::from_digits("ff", 16).unwrap(), Int::from(255));
        assert_eq!(Int::from_digits("17", 8).unwrap(), Int::from(15));
        assert_eq!(Int::from_digits("1010", 2).unwrap(), Int::from(10));
        assert_eq!(
            Int::from_digits("123456789012345678901234567890", 10)
                .unwrap()
                .to_string(),
            "123456789012345678901234567890"
        );
    }

    #[test]
    fn integral_float_uses_the_same_representation_as_an_integer_literal() {
        assert_eq!(
            Int::from_integral_f64(-9_223_372_036_854_775_808.0),
            Int::from(i64::MIN)
        );
    }
}
