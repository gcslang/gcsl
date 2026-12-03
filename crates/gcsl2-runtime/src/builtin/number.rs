use num_bigint::BigInt;
use num_rational::BigRational;
use num_traits::ToPrimitive;

use super::{Answer, Int, Value, finite, float, integer, string};
use crate::int::MAX_INT_BITS;

pub(super) fn parse_int(args: &[Value]) -> Answer {
    let parsed = || {
        let text = string(&args[0]);
        let radix = u32::try_from(integer(&args[1]).to_i64()?).ok()?;
        if !(2..=36).contains(&radix) {
            return None;
        }
        let digits = text.strip_prefix(['-', '+']).unwrap_or(text);
        if digits.is_empty() || !digits.chars().all(|ch| ch.is_digit(radix)) {
            return None;
        }
        let digits = digits.trim_start_matches('0');
        if digits.is_empty() {
            return Some(0.into());
        }
        // Even in base two, that many significant digits would exceed the limit.
        if digits.len() as u64 > MAX_INT_BITS {
            return None;
        }
        let number = BigInt::parse_bytes(digits.as_bytes(), radix)?;
        Int::from_big(if text.starts_with('-') {
            -number
        } else {
            number
        })
        .ok()
    };
    Ok(parsed().map_or(Value::None, Value::from))
}

pub(super) fn parse_float(args: &[Value]) -> Answer {
    Ok(string(&args[0]).parse().map_or(Value::None, finite))
}

pub(super) fn to_float(args: &[Value]) -> Answer {
    Ok(match args[0].plain_ref() {
        Value::Int(number) => number.to_f64().map_or(Value::None, finite),
        Value::Float(number) => Value::from(*number),
        _ => unreachable!("a number"),
    })
}

pub(super) fn math(args: &[Value]) -> Answer {
    let x = float(&args[0]);
    Ok(finite(match string(&args[1]) {
        "sqrt" => x.sqrt(),
        "exp" => x.exp(),
        "ln" => x.ln(),
        "sin" => x.sin(),
        "cos" => x.cos(),
        "tan" => x.tan(),
        "asin" => x.asin(),
        "acos" => x.acos(),
        "atan" => x.atan(),
        _ => unreachable!("a mathematical operation"),
    }))
}

pub(super) fn math_pair(args: &[Value]) -> Answer {
    let x = float(&args[0]);
    let y = float(&args[1]);
    Ok(finite(match string(&args[2]) {
        "log" if y <= 0.0 || y == 1.0 => return Ok(Value::None),
        "log" => x.log(y),
        "atan2" => x.atan2(y),
        _ => unreachable!("a mathematical operation"),
    }))
}

pub(super) fn to_integral(args: &[Value]) -> Answer {
    let x = float(&args[0]);
    let rounded = match string(&args[1]) {
        "floor" => x.floor(),
        "ceil" => x.ceil(),
        "round" => x.round(),
        "truncate" => x.trunc(),
        _ => unreachable!("an integer rounding rule"),
    };
    Ok(Value::from(Int::from_integral_f64(rounded)))
}

pub(super) fn round_to(args: &[Value]) -> Answer {
    let x = float(&args[0]);
    let places = integer(&args[1]);
    if places >= &325.into() || x == 0.0 {
        return Ok(finite(x));
    }
    if places <= &(-310).into() {
        return Ok(finite(0.0_f64.copysign(x)));
    }
    let places = places.to_i64().expect("the number of places is in range");
    let scale = BigInt::from(10).pow(u32::try_from(places.unsigned_abs()).expect("small exponent"));
    // Round the stored binary number exactly. Floating multiplication by
    // the scale could move a value across the midpoint before rounding.
    let exact = BigRational::from_float(x).expect("the float is finite");
    let rounded = if places >= 0 {
        (exact * &scale).round() / &scale
    } else {
        (exact / &scale).round() * &scale
    };
    Ok(rounded.to_f64().map_or(Value::None, |value| {
        finite(if value == 0.0 {
            value.copysign(x)
        } else {
            value
        })
    }))
}

pub(super) fn bits(args: &[Value]) -> Answer {
    let x = integer(&args[0]);
    let y = integer(&args[1]);
    let result = match string(&args[2]) {
        "and" => x.to_big() & y.to_big(),
        "or" => x.to_big() | y.to_big(),
        "xor" => x.to_big() ^ y.to_big(),
        direction @ ("left" | "right") => {
            if y < &0.into() {
                return Ok(Value::None);
            }
            let count = y.to_i64().and_then(|count| u64::try_from(count).ok());
            if direction == "left" {
                if x.bits() == 0 {
                    return Ok(Value::from(0));
                }
                let Some(count) = count.filter(|&count| count <= MAX_INT_BITS - x.bits()) else {
                    return Ok(Value::None);
                };
                x.to_big() << count
            } else if let Some(count) = count.filter(|&count| count < x.bits()) {
                x.to_big() >> count
            } else {
                return Ok(Value::from(if x < &0.into() { -1 } else { 0 }));
            }
        }
        _ => unreachable!("a bitwise operation"),
    };
    Ok(Int::from_big(result).ok().map_or(Value::None, Value::from))
}
