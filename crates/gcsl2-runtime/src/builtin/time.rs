//! Exact time quantities. Round only when crossing into whole nanoseconds.
pub(super) mod instant;

use std::fmt::Write;

use num_bigint::BigInt;
use num_integer::Integer;
use num_rational::BigRational;
use num_traits::{Signed, Zero};

use super::{Answer, Int, Value, flag, integer, string};
use crate::ArithError;

pub(super) fn scale(args: &[Value]) -> Answer {
    let nanos = integer(&args[0]);
    let divide = flag(&args[2]);
    let ratio = match args[1].plain_ref() {
        Value::Int(n) if !divide => return Ok(Value::Int(nanos.mul(n)?)),
        Value::Int(n) => BigRational::from_integer(n.to_big()),
        Value::Float(n) => BigRational::from_float(n.get()).expect("finite float"),
        _ => unreachable!("a numeric factor"),
    };
    let scaled = if divide {
        if ratio.is_zero() {
            return Err(ArithError::DivisionByZero.into());
        }
        BigRational::from_integer(nanos.to_big()) / ratio
    } else {
        ratio * nanos.to_big()
    };
    Ok(Value::Int(Int::from_big(scaled.round().to_integer())?))
}

const SECOND: i64 = 1_000_000_000;

// In descending magnitude for formatting.
const UNITS: &[(&str, i64)] = &[
    ("d", 86400 * SECOND),
    ("h", 3600 * SECOND),
    ("m", 60 * SECOND),
    ("s", SECOND),
    ("ms", 1_000_000),
    ("us", 1000),
    ("ns", 1),
];

pub(super) fn parse_duration(args: &[Value]) -> Answer {
    Ok(duration(string(&args[0])).map_or(Value::None, Value::Int))
}

// Callers have already checked the digits. Each significant decimal place
// after the first needs at least three bits, so reject impossible inputs
// before allocating a large integer.
fn decimal(digits: &str) -> Option<Int> {
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some(Int::from(0));
    }
    if digits.len() as u64 > crate::MAX_INT_BITS / 3 + 1 {
        return None;
    }
    Int::from_digits(digits, 10).ok()
}

fn duration(text: &str) -> Option<Int> {
    let mut rest = text.strip_prefix(['-', '+']).unwrap_or(text);
    let mut total = Int::from(0);
    if rest.is_empty() {
        return None;
    }
    while !rest.is_empty() {
        let end = rest.find(|c: char| !c.is_ascii_digit())?;
        if end == 0 {
            return None;
        }
        let whole = decimal(&rest[..end])?;
        rest = &rest[end..];
        let mut fraction = None;
        if let Some(tail) = rest.strip_prefix('.') {
            let digits = tail.find(|c: char| !c.is_ascii_digit())?;
            if digits == 0 {
                return None;
            }
            fraction = Some(tail[..digits].trim_end_matches('0'));
            rest = &tail[digits..];
        }
        let (suffix, scale) = UNITS
            .iter()
            .filter(|(suffix, _)| rest.starts_with(suffix))
            .max_by_key(|(suffix, _)| suffix.len())?;
        rest = &rest[suffix.len()..];
        total = total.add(&whole.mul(&Int::from(*scale)).ok()?).ok()?;
        if let Some(digits) = fraction.filter(|s| !s.is_empty()) {
            // No unit has more than 16 factors of either 2 or 5.
            if digits.len() > 16 {
                return None;
            }
            let numerator = digits.parse::<i128>().ok()? * i128::from(*scale);
            let denominator = 10_i128.pow(u32::try_from(digits.len()).ok()?);
            if numerator % denominator != 0 {
                return None;
            }
            let extra = i64::try_from(numerator / denominator).ok()?;
            total = total.add(&Int::from(extra)).ok()?;
        }
    }
    Some(if text.starts_with('-') {
        total.neg()
    } else {
        total
    })
}

pub(super) fn show_duration(args: &[Value]) -> Answer {
    let n = integer(&args[0]).to_big();
    if n.is_zero() {
        return Ok(Value::from("0s"));
    }
    let mut out = String::new();
    if n.is_negative() {
        out.push('-');
    }
    let mut rest = n.abs();
    for (suffix, scale) in UNITS {
        let (value, left) = rest.div_rem(&BigInt::from(*scale));
        if !value.is_zero() {
            write!(out, "{value}{suffix}").expect("write to String");
        }
        rest = left;
        if rest.is_zero() {
            break;
        }
    }
    Ok(Value::from(out))
}
