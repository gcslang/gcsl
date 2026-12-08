---
title: Bytes
type: reference
description: How GCSL 2 holds binary data as Bytes, how to make bytes from
  text, integers, hex, and base64, how to read them back, index, slice,
  join, compare, and iterate them, how to hash bytes and strings, and the
  errors these methods throw.
related:
  - gcsl2/language/strings
  - gcsl2/language/string-methods
  - gcsl2/language/lists-and-ranges
---

`Bytes` is the type of binary data: an immutable run of bytes, each an
integer from 0 to 255. A file's contents, a digest, or a key are bytes
rather than text. The prelude declares `Bytes`, so every file can use it.

```gcsl
let data = "héllo".toBytes()
data.len()     # 6
data.hex()     # "68c3a96c6c6f"
data[1..3]     # Bytes.fromHex("c3a9")
```

Bytes have no literal. Their debug form is the call that makes them, such
as `Bytes.fromHex("c3a9")`, which you can paste back into a program.

## Making bytes

| Member | Result | Example | Gives |
| --- | --- | --- | --- |
| `text.toBytes()` | A string's UTF-8 form. | `"é".toBytes()` | `Bytes.fromHex("c3a9")` |
| `Bytes.of(values)` | Bytes from a list of integers, each from 0 to 255. | `Bytes.of([0, 255])` | `Bytes.fromHex("00ff")` |
| `Bytes.fromHex(text)` | Bytes from hex in either case, two digits for each byte. | `Bytes.fromHex("0A0b")` | `Bytes.fromHex("0a0b")` |
| `Bytes.fromBase64(text)` | Bytes from base64 in the standard or the URL-safe alphabet, padded or not. | `Bytes.fromBase64("aGk")` | `Bytes.fromHex("6869")` |

`Bytes.of` throws `Error::InvalidArgument` for an integer outside 0 to
255, naming its position in the list.

`Bytes.fromHex` and `Bytes.fromBase64` throw `Error::Parse` for any other
text: spaces, a prefix such as `0x`, an odd number of hex digits, or
base64 with the wrong padding. Base64 whose unused final bits aren't zero
is rejected too, so each text stands for one value:
`Bytes.fromBase64("AB==")` throws, and `Bytes.fromBase64("AA==")` gives
`Bytes.fromHex("00")`.

## Reading bytes

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `base64(urlSafe = false)` | Padded base64, or unpadded base64 in the URL-safe alphabet if `urlSafe` is `true`. | `Bytes.of([251, 255]).base64(urlSafe = true)` | `"-_8"` |
| `hash(algorithm = "sha256")` | The digest, in lowercase hex. | `"abc".toBytes().hash("md5")` | `"900150983cd24fb0d6963f7d28e17f72"` |
| `hex()` | Lowercase hex, two digits for each byte. | `Bytes.of([0, 255]).hex()` | `"00ff"` |
| `isEmpty()` | Whether there are no bytes. | `Bytes.of([]).isEmpty()` | `true` |
| `len()` | The number of bytes. | `"é".toBytes().len()` | `2` |
| `toText()` | The text the bytes are in UTF-8. | `Bytes.of([104, 105]).toText()` | `"hi"` |

`toText()` throws `Error::NotText` if the bytes aren't UTF-8. Its
`position` field is the first byte that isn't part of a whole character:

```gcsl
let data = Bytes.of([104, 105, 255])
try {
    data.toText()
} catch err {
    Error::NotText => err.position    # 2
}
```

## Hashing

`hash(algorithm = "sha256")` gives a digest in lowercase hex. The
algorithms are `"sha256"`, `"sha512"`, `"blake3"`, `"sha1"`, and `"md5"`.
Any other name is an error before the program runs. A string has the same
method, which hashes its UTF-8 form:

```gcsl
"abc".hash()             # "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
"abc".hash("sha1")       # "a9993e364706816aba3e25717850c26c9cd0d89d"
```

SHA-1 and MD5 are not secure against collisions. Use them only to match
digests that other tools already publish.

## Indexing and slicing

Bytes are indexed and sliced as a list is. `b[i]` gives the byte at a
position as an `Int`, and a negative position counts from the end. A slice
takes a range and gives bytes:

```gcsl
let b = Bytes.of([10, 20, 30])
[b[0], b[-1]]          # [10, 30]
[b[1..], b[..-1]]      # [Bytes.fromHex("141e"), Bytes.fromHex("0a14")]
```

An index outside the bytes throws `Error::IndexOutOfRange`, and a slice
that reaches past either end, or ends before it starts, throws
`Error::SliceOutOfRange`. Each has `sequence = "bytes"`.

## Joining, comparing, and iterating

`+` joins two runs of bytes. `==` compares bytes by their contents, and
bytes are never equal to a value of another type: comparing bytes with a
string or a list is an error before the program runs.

`<`, `<=`, `>`, `>=`, and `compare(other)` order bytes byte by byte. Bytes
that are a prefix of others come first.

```gcsl
Bytes.of([1]) + Bytes.of([2, 3])          # Bytes.fromHex("010203")
"hi".toBytes() == Bytes.of([104, 105])    # true
Bytes.of([1]) < Bytes.of([1, 0])          # true
```

Bytes are an iterable of integers. A `for` loop and a spread give each
byte as an `Int`, and `in` asks whether a byte is there:

```gcsl
let b = Bytes.of([1, 2, 3])
let mut sum = 0
for byte in b { sum += byte }
[sum, [...b], 2 in b]    # [6, [1, 2, 3], true]
```

Bytes can't be interpolated into a string, because they aren't text.
Convert them first, with `toText()`, `hex()`, or `base64()`.

## Bytes as keys and payloads

Bytes can be an object's key. Two keys with the same bytes are the same
key. A distinct type can hold bytes as its payload, and keeps the methods
of `Bytes`:

```gcsl
type Digest = distinct Bytes

let digest = Digest{ "abc".toBytes() }
digest.hex()    # "616263"
```

## Hosts and bytes

A host gives and takes bytes as a Rust `Vec<u8>`, an `Arc<[u8]>`, or a
`&[u8]`. See [Embedding GCSL 2](~gcsl2/getting-started/embedding-gcsl).

`Bytes` is declared in the prelude as `extern "builtin" type Bytes`: the
runtime provides it. See
[Extern declarations](~gcsl2/language/extern-declarations#runtime-types).
