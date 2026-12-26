---
title: Text and bytes
type: reference
description: Every method that strings and bytes have.
---

Positions and lengths in a string count characters, starting at 0. Where a method looks for some text, you can give it a
[regular expression](~gcsl/standard-modules/regular-expressions) as well.

## Ask about a string

```gcsl
"beach.jpg".len()  # 9
"".isEmpty()  # true
"  ".isBlank()  # true
"beach.jpg".startsWith("be")  # true
"beach.jpg".endsWith(".jpg")  # true
"beach.jpg".contains("each")  # true
"beach.jpg".indexOf("a")  # 2
"a/b/c".lastIndexOf("/")  # 3
"beach.jpg".indexOf("z")  # none
```

`"each" in "beach.jpg"` is another way to write `contains`.

Four more look at every character: `isAlphabetic()`, `isNumeric()`, `isWhitespace()` and `isAscii()`. All but `isAscii`
are `false` for an empty string.

## Take a piece

```gcsl
"beach.jpg"[0]  # "b"
"beach.jpg"[0..5]  # "beach"
"beach.jpg"[-3..]  # "jpg"
"  beach ".trim()  # "beach"
"--beach-".trim("-")  # "beach"
"IMG_beach".removePrefix("IMG_")  # "beach"
"beach.jpg".removeSuffix(".jpg")  # "beach"
```

`trimStart` and `trimEnd` look at one end only. What you give to `trim` is a set of characters, not a word.

## Split and join

```gcsl
"photos, music".split(", ")  # ["photos", "music"]
"a  b   c".split()  # ["a", "b", "c"]
"a=b=c".split("=", limit = 2)  # ["a", "b=c"]
"one\ntwo\n".lines()  # ["one", "two"]
["photos", "music"].join(", ")  # "photos, music"
```

A string is also something that you can loop over, a character at a time, so it has the [list
methods](~gcsl/built-in-methods/lists) too: `"abc".toList()` gives `["a", "b", "c"]`.

## Change it

Each gives a new string:

```gcsl
"beach".upper()  # "BEACH"
"BEACH".lower()  # "beach"
"a-b-c".replace("-", "_")  # "a_b_c"
"a-b-c".replace("-", "_", limit = 1)  # "a_b-c"
"ab".repeat(3)  # "ababab"
"7".padStart(3)  # "  7"
"7".padStart(3, fill = "0")  # "007"
"7".padEnd(3, fill = ".")  # "7.."
"beach".reverse()  # "hcaeb"
"one\ntwo".indent("  ")  # "  one\n  two"
```

`indent` leaves blank lines alone.

## Turn it into something else

```gcsl
"beach".toBytes().hex()  # "6265616368"
"beach".hash("md5")  # "7193529abbf96dcc058f06d45121d8b1"
"hé".codePoints()  # [104, 233]
String.fromCodePoints([104, 233])  # "hé"
```

`hash()` without a name uses SHA-256. The others are `"sha512"`, `"blake3"`, `"sha1"` and `"md5"`.

To get a number, use [`Int.parse` or `Float.parse`](~gcsl/built-in-methods/numbers).

## Strings inside strings

A value in `{…}` shows its `toString()`. `debugString()` gives the form that you'd write in a program, which every value
has:

```gcsl
"beach".debugString()  # "\"beach\""
[1, 2].debugString()  # "[1, 2]"
```

## Bytes

`Bytes` holds data that isn't text, such as part of a picture. Each byte is a number from 0 to 255:

```gcsl
Bytes.of([104, 105])  # Bytes.fromHex("6869")
Bytes.of([104, 105]).toText()  # "hi"
Bytes.fromHex("6869").len()  # 2
Bytes.fromHex("6869")[0]  # 104
Bytes.fromHex("6869").base64()  # "aGk="
Bytes.fromBase64("aGk=").toText()  # "hi"
"hi".toBytes() + "!".toBytes()  # Bytes.fromHex("686921")
```

`base64(urlSafe = true)` uses the alphabet for web addresses. Bytes also have `hex()`, `hash()` and `isEmpty()`, can be
sliced and compared, and have the [list methods](~gcsl/built-in-methods/lists). `toText` throws an `Error::NotText` if
they aren't UTF-8.
