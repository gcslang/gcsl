//! Uniform samples from the operating system. Values outside the wanted
//! interval are drawn again instead of folding them back with a remainder.
use crate::{Bindings, Int};

use super::{Error, hex};

fn unavailable(error: getrandom::Error) -> Error {
    Error::io("random", error)
}

fn sample(limit: u64, mut next: impl FnMut() -> Result<u64, Error>) -> Result<u64, Error> {
    if limit == 1 {
        return Ok(0);
    }
    let mask = u64::MAX >> (limit - 1).leading_zeros();
    loop {
        let value = next()? & mask;
        if value < limit {
            return Ok(value);
        }
    }
}

fn below(limit: Int) -> Result<Int, Error> {
    if let Some(n) = limit.to_i64() {
        if n <= 0 {
            return Err(Error::io("random", "expected a positive limit"));
        }
        return sample(n as u64, || getrandom::u64().map_err(unavailable))
            .map(|i| Int::from(i as i64));
    }
    if limit < Int::from(0) {
        return Err(Error::io("random", "expected a positive limit"));
    }
    let bits = limit.bits();
    let mut bytes = vec![0; bits.div_ceil(8) as usize];
    let mask = u8::MAX >> ((8 - bits % 8) % 8);
    loop {
        getrandom::fill(&mut bytes).map_err(unavailable)?;
        bytes[0] &= mask;
        let value = Int::from_digits(&hex(&bytes), 16).expect("no more bits than the limit");
        if value < limit {
            return Ok(value);
        }
    }
}

fn fraction() -> Result<f64, Error> {
    const DENOMINATOR: u64 = 1 << f64::MANTISSA_DIGITS;
    let bits = getrandom::u64().map_err(unavailable)? >> (64 - f64::MANTISSA_DIGITS);
    Ok((bits as f64) / (DENOMINATOR as f64))
}

fn permutation(count: i64) -> Result<Vec<i64>, Error> {
    let mut indexes = (0..count).collect::<Vec<_>>();
    // Refill in batches so large lists don't make one system call per item.
    let mut bytes = [0u8; 2048];
    let mut at = bytes.len();
    let mut next = || {
        if at == bytes.len() {
            getrandom::fill(&mut bytes).map_err(unavailable)?;
            at = 0;
        }
        at += 8;
        Ok(u64::from_ne_bytes(
            bytes[at - 8..at].try_into().expect("eight bytes"),
        ))
    };
    for end in (1..indexes.len()).rev() {
        let pick = sample(end as u64 + 1, &mut next)?;
        indexes.swap(end, pick as usize);
    }
    Ok(indexes)
}

fn digits(length: i64) -> Result<String, Error> {
    // The same expansion limit as the built-in text operations.
    if !(0..=64 * 1024 * 1024).contains(&length) {
        return Err(Error::invalid(
            "length",
            "expected a length from 0 to 67108864",
        ));
    }
    let length = length as usize;
    let mut bytes = vec![0; length.div_ceil(2)];
    getrandom::fill(&mut bytes).map_err(unavailable)?;
    let mut text = hex(&bytes);
    text.truncate(length);
    Ok(text)
}

pub(super) fn bind(bindings: &mut Bindings) {
    bindings.function("random:below", below);
    bindings.function("random:fraction", fraction);
    bindings.function("random:permutation", permutation);
    bindings.function("random:digits", digits);
}
