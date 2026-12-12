//! The primitives of `Bytes`.

use std::cmp::Ordering;
use std::sync::Arc;

use super::{Answer, Value, flag, integer, length, string};

fn bytes(value: &Value) -> &Arc<[u8]> {
    let Value::Bytes(bytes) = value.plain_ref() else {
        unreachable!("bytes")
    };
    bytes
}

fn made(bytes: impl Into<Arc<[u8]>>) -> Value {
    Value::Bytes(bytes.into())
}

pub(super) fn from_string(args: &[Value]) -> Answer {
    Ok(made(string(&args[0]).as_bytes()))
}

pub(super) fn len(args: &[Value]) -> Answer {
    Ok(length(bytes(&args[0]).len()))
}

pub(super) fn at(args: &[Value]) -> Answer {
    let bytes = bytes(&args[0]);
    Ok(crate::eval::position(integer(&args[1]), bytes.len())
        .map_or(Value::None, |at| Value::from(i64::from(bytes[at]))))
}

pub(super) fn slice(args: &[Value]) -> Answer {
    let bytes = bytes(&args[0]);
    let (bounds, by) = args[1].range_parts().expect("a range");
    if by != &crate::Int::ONE {
        let Some(slice) = crate::eval::SteppedSlice::new(bounds, by, bytes.len()) else {
            return Ok(Value::None);
        };
        return Ok(made(
            slice.positions().map(|i| bytes[i]).collect::<Vec<_>>(),
        ));
    }
    Ok(match crate::eval::slice_bounds(bounds, bytes.len()) {
        Some((0, end)) if end == bytes.len() => made(bytes.clone()),
        Some((start, end)) => made(&bytes[start..end]),
        None => Value::None,
    })
}

pub(super) fn join(args: &[Value]) -> Answer {
    let (left, right) = (bytes(&args[0]), bytes(&args[1]));
    if right.is_empty() {
        return Ok(args[0].plain_ref().clone());
    }
    if left.is_empty() {
        return Ok(args[1].plain_ref().clone());
    }
    Ok(made([&left[..], &right[..]].concat()))
}

pub(super) fn compare(args: &[Value]) -> Answer {
    Ok(Value::from(match bytes(&args[0]).cmp(bytes(&args[1])) {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }))
}

pub(super) fn items(args: &[Value]) -> Answer {
    Ok(Value::list(
        bytes(&args[0])
            .iter()
            .map(|&byte| Value::from(i64::from(byte))),
    ))
}

/// The bytes the integers stand for, or the position of the first that is
/// not from 0 to 255.
pub(super) fn of(args: &[Value]) -> Answer {
    let Value::List(values) = args[0].plain_ref() else {
        unreachable!("a list")
    };
    let values = values.finished().expect("the list is complete");
    let mut out = Vec::with_capacity(values.len());
    for (at, value) in values.iter().enumerate() {
        let value = value.value().expect("the list is complete");
        match integer(&value)
            .to_i64()
            .and_then(|value| u8::try_from(value).ok())
        {
            Some(byte) => out.push(byte),
            None => return Ok(length(at)),
        }
    }
    Ok(made(out))
}

/// The bytes UTF-8 text is, or the position of the first byte that is
/// not part of a character.
pub(super) fn to_text(args: &[Value]) -> Answer {
    Ok(match std::str::from_utf8(bytes(&args[0])) {
        Ok(text) => Value::from(text),
        Err(error) => length(error.valid_up_to()),
    })
}

pub(super) fn hex(args: &[Value]) -> Answer {
    let mut text = String::with_capacity(bytes(&args[0]).len() * 2);
    crate::value::write_hex(&mut text, bytes(&args[0])).expect("a string can be written");
    Ok(Value::from(text))
}

/// The bytes two hex digits in either case stand for, each; `none` for
/// any other text.
pub(super) fn from_hex(args: &[Value]) -> Answer {
    let text = string(&args[0]).as_bytes();
    if !text.len().is_multiple_of(2) {
        return Ok(Value::None);
    }
    let digit = |c: u8| char::from(c).to_digit(16).map(|digit| digit as u8);
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.chunks(2) {
        let (Some(high), Some(low)) = (digit(pair[0]), digit(pair[1])) else {
            return Ok(Value::None);
        };
        out.push((high << 4) | low);
    }
    Ok(made(out))
}

/// The bytes' digest by the algorithm named, in lower-case hex.
pub(super) fn hash(args: &[Value]) -> Answer {
    use sha2::Digest as _;
    let bytes = bytes(&args[0]);
    let digest: Vec<u8> = match string(&args[1]) {
        "sha256" => sha2::Sha256::digest(bytes).to_vec(),
        "sha512" => sha2::Sha512::digest(bytes).to_vec(),
        "sha1" => sha1::Sha1::digest(bytes).to_vec(),
        "md5" => md5::Md5::digest(bytes).to_vec(),
        "blake3" => blake3::hash(bytes).as_bytes().to_vec(),
        _ => unreachable!("the checker allows only the algorithms listed"),
    };
    let mut text = String::with_capacity(digest.len() * 2);
    crate::value::write_hex(&mut text, &digest).expect("a string can be written");
    Ok(Value::from(text))
}

const STANDARD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL_SAFE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

/// Base64 in the standard alphabet, padded, or in the url-safe one,
/// unpadded, as URLs and tokens write it.
pub(super) fn base64(args: &[Value]) -> Answer {
    let url_safe = flag(&args[1]);
    let alphabet = if url_safe { URL_SAFE } else { STANDARD };
    let bytes = bytes(&args[0]);
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let group = chunk.iter().enumerate().fold(0u32, |group, (at, &byte)| {
            group | (u32::from(byte) << (16 - 8 * at))
        });
        for at in 0..4 {
            if at <= chunk.len() {
                let sextet = (group >> (18 - 6 * at)) & 0x3f;
                text.push(char::from(alphabet[sextet as usize]));
            } else if !url_safe {
                text.push('=');
            }
        }
    }
    Ok(Value::from(text))
}

/// The bytes base64 in either alphabet stands for, padded or not; `none`
/// for any other text, including one whose unused final bits are not
/// zero, so that each text has one meaning.
pub(super) fn from_base64(args: &[Value]) -> Answer {
    let text = string(&args[0]).as_bytes();
    let unpadded = text
        .strip_suffix(b"==")
        .or_else(|| text.strip_suffix(b"="))
        .unwrap_or(text);
    if unpadded.len() != text.len() && !text.len().is_multiple_of(4) {
        return Ok(Value::None);
    }
    if unpadded.len() % 4 == 1 {
        return Ok(Value::None);
    }
    let sextet = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::with_capacity(unpadded.len() / 4 * 3 + 2);
    for chunk in unpadded.chunks(4) {
        let mut group = 0u32;
        for (at, &c) in chunk.iter().enumerate() {
            let Some(sextet) = sextet(c) else {
                return Ok(Value::None);
            };
            group |= sextet << (18 - 6 * at);
        }
        // Two characters give one byte, three give two, four give three.
        let count = chunk.len() - 1;
        if group & (0x00ff_ffff >> (8 * count)) != 0 {
            return Ok(Value::None);
        }
        out.extend((0..count).map(|at| (group >> (16 - 8 * at)) as u8));
    }
    Ok(made(out))
}
