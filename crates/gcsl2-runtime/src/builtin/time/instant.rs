//! UTC instants. Keep the unbounded part of a timestamp in whole
//! Gregorian cycles. Inside one cycle, both the day and the time of
//! day fit in small integers. No floating-point or local time conversion.

use std::fmt::Write;

use num_bigint::BigInt;
use num_integer::Integer;
use num_traits::{Signed, ToPrimitive};

use super::{Answer, Int, SECOND, Value, integer, string};

const DAY: i64 = 86_400 * SECOND;

// Count from January 1 of year 1, with year 0 preceding it.
const fn days(years: i64) -> i64 {
    years * 365 + years / 4 - years / 100 + years / 400
}
const CYCLE: i64 = days(400);
const EPOCH: i64 = days(1969);

fn months(year: i64) -> [i64; 12] {
    let leap = days(year) - days(year - 1) - 365;
    [31, 28 + leap, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]
}

fn pair(text: &str) -> Option<i64> {
    (text.len() == 2 && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

fn offset(zone: &str) -> Option<i64> {
    if matches!(zone, "Z" | "z") {
        return Some(0);
    }
    let rest = zone.strip_prefix(['-', '+'])?;
    let h = pair(rest.get(..2)?)?;
    let tail = &rest[2..];
    let m = if tail.is_empty() {
        0
    } else {
        pair(tail.strip_prefix(':').unwrap_or(tail))?
    };
    if h > 23 || m > 59 {
        return None;
    }
    Some((h * 60 + m) * if zone.starts_with('-') { -60 } else { 60 })
}

pub(in crate::builtin) fn parse(text: &str) -> Option<Int> {
    let (date, time) = text.split_once(['T', 't'])?;
    let (year_month, d) = date.rsplit_once('-')?;
    let (y, m) = year_month.rsplit_once('-')?;
    let digits = y.strip_prefix(['+', '-']).unwrap_or(y);
    if digits.len() < 4
        || (digits.len() != 4 && y == digits)
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let year = super::decimal(digits)?.to_big();
    let year = if y.starts_with('-') { -year } else { year };
    let (cycles, index) = (year - 1_i64).div_mod_floor(&BigInt::from(400));
    let index = index.to_i64()?;
    let lengths = months(index + 1);
    let month = usize::try_from(pair(m)? - 1).ok()?;
    let day = pair(d)?;
    if !(1..=*lengths.get(month)?).contains(&day) {
        return None;
    }
    let date =
        cycles * CYCLE + days(index) + lengths[..month].iter().sum::<i64>() + day - 1_i64 - EPOCH;

    let (clock, zone) = time.split_at(time.find(['Z', 'z', '+', '-'])?);
    let (clock, subsecond) = match clock.split_once(['.', ',']) {
        None => (clock, 0),
        Some((clock, fraction)) => {
            if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let fraction = fraction.trim_end_matches('0');
            let places = 9u32.checked_sub(u32::try_from(fraction.len()).ok()?)?;
            let n = if fraction.is_empty() {
                0
            } else {
                fraction.parse::<i64>().ok()?
            };
            (clock, n * 10_i64.pow(places))
        }
    };
    let (h, rest) = clock.split_once(':')?;
    let (m, s) = rest.split_once(':')?;
    let (h, m, s) = (pair(h)?, pair(m)?, pair(s)?);
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    let seconds = h * 3600 + m * 60 + s - offset(zone)?;
    Int::from_big(date * DAY + seconds * SECOND + subsecond).ok()
}

fn show(nanos: &Int) -> String {
    let (date, time) = nanos.to_big().div_mod_floor(&BigInt::from(DAY));
    let time = time.to_i64().expect("less than one day");
    let (cycles, day) = (date + EPOCH).div_mod_floor(&BigInt::from(CYCLE));
    let day = day.to_i64().expect("less than one cycle");
    let (mut lo, mut hi) = (0, 400);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if days(mid) <= day {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let year = cycles * 400_i64 + lo + 1_i64;
    let mut day = day - days(lo);
    let mut month = 1;
    for length in months(lo + 1) {
        if day < length {
            break;
        }
        day -= length;
        month += 1;
    }
    let mut text = if year.is_negative() {
        format!("-{:04}", -year)
    } else if year > BigInt::from(9999) {
        format!("+{year}")
    } else {
        format!("{year:04}")
    };
    let seconds = time / SECOND;
    write!(
        text,
        "-{month:02}-{:02}T{:02}:{:02}:{:02}",
        day + 1,
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60
    )
    .expect("write to String");
    if time % SECOND != 0 {
        write!(text, ".{:09}", time % SECOND).expect("write to String");
        while text.ends_with('0') {
            text.pop();
        }
    }
    text.push('Z');
    text
}

pub(crate) fn read(args: &[Value]) -> Answer {
    Ok(parse(string(&args[0])).map_or(Value::None, Value::Int))
}

pub(crate) fn display(args: &[Value]) -> Answer {
    Ok(Value::from(show(integer(&args[0]))))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_years_ignore_leading_zeros_and_bound_the_significant_part() {
        let len = usize::try_from(crate::MAX_INT_BITS / 3 + 2).unwrap();
        let zeros = "0".repeat(len);
        assert_eq!(
            parse(&format!("+{zeros}1970-01-01T00:00:00Z")),
            Some(Int::from(0))
        );
        assert!(parse(&format!("+1{zeros}-01-01T00:00:00Z")).is_none());
    }

    #[test]
    fn every_date_in_a_gregorian_cycle_counts_from_the_epoch() {
        let mut count = 0_i64;
        for year in 1970..2370 {
            let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
            for month in 1..=12 {
                let length = match month {
                    2 if leap => 29,
                    2 => 28,
                    4 | 6 | 9 | 11 => 30,
                    _ => 31,
                };
                for day in 1..=length {
                    let text = format!("{year}-{month:02}-{day:02}T00:00:00Z");
                    let n = Int::from(count).mul(&Int::from(DAY)).unwrap();
                    assert_eq!(show(&n), text);
                    assert_eq!(parse(&text), Some(n));
                    count += 1;
                }
            }
        }
        assert_eq!(count, CYCLE);
    }
}
