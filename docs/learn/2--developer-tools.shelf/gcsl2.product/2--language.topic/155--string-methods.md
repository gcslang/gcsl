---
title: String Methods
type: reference
description: Methods for searching Unicode strings, making new strings, and reading their code points.
related:
  - gcsl2/language/strings
  - gcsl2/language/number-methods
  - gcsl2/language/regex
---

String methods search and transform Unicode text. Lengths, positions, and
widths count code points. For example, a letter followed by a combining
accent counts as two code points.

Use a regular expression like `re"\d+"` wherever one of the following
methods takes a substring. For example, `"pkg42".contains(re"\d+")`
gives `true`.

## Searching and classifying

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `compare(other)` | `-1`, `0`, or `1` in code-point order. | `"a".compare("é")` | `-1` |
| `contains(part)` | Whether the string contains the substring. | `"café".contains("fé")` | `true` |
| `endsWith(suffix)` | Whether the string ends with the suffix. | `"café".endsWith("é")` | `true` |
| `indexOf(part)` | The first position, starting at zero, or `none` if absent. | `"été".indexOf("t")` | `1` |
| `isAlphabetic()` | Whether the string is nonempty and every code point is alphabetic. | `"éβ".isAlphabetic()` | `true` |
| `isAscii()` | Whether all code points are ASCII. An empty string is ASCII. | `"café".isAscii()` | `false` |
| `isBlank()` | Whether the string is empty or only whitespace. | `"\u{2003}".isBlank()` | `true` |
| `isEmpty()` | Whether the string is empty. | `"".isEmpty()` | `true` |
| `isNumeric()` | Whether the string is nonempty and every code point is numeric. | `"٤²".isNumeric()` | `true` |
| `isWhitespace()` | Whether the string is nonempty and every code point is whitespace. | `"\t\n".isWhitespace()` | `true` |
| `lastIndexOf(part)` | The last position, or `none` if absent. | `"été".lastIndexOf("é")` | `2` |
| `len()` | The number of code points. | `"aé🙂".len()` | `3` |
| `startsWith(prefix)` | Whether the string starts with the prefix. | `"café".startsWith("ca")` | `true` |

An empty substring matches at each boundary, including at the start and
end. For example, `indexOf` returns zero for an empty substring, and
`lastIndexOf` returns the string's length.

## Making a new string

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `indent(prefix)` | Each nonblank line prefixed, with line endings preserved. | `"a\n\nβ".indent("> ")` | `"> a\n\n> β"` |
| `lower()` | Unicode lowercase text. | `"ΟΣ".lower()` | `"ος"` |
| `padEnd(width, fill = " ")` | Text padded at the end to the given width. | `"x".padEnd(4, fill = "é🙂")` | `"xé🙂é"` |
| `padStart(width, fill = " ")` | Text padded at the start to the given width. | `"x".padStart(3)` | `"  x"` |
| `removePrefix(prefix)` | The string with the prefix removed if present. | `"libz".removePrefix("lib")` | `"z"` |
| `removeSuffix(suffix)` | The string with the suffix removed if present. | `"make.gcsl".removeSuffix(".gcsl")` | `"make"` |
| `repeat(count)` | The string repeated `count` times. | `"é".repeat(3)` | `"ééé"` |
| `replace(old, new, limit = none)` | All nonoverlapping matches replaced, or the first `limit`. | `"été".replace("é", "e", limit = 1)` | `"eté"` |
| `reverse()` | The code points in reverse order. | `"aé🙂".reverse()` | `"🙂éa"` |
| `trim(chars = none)` | Removes whitespace or the given set of code points from both ends. | `"é🙂xé".trim("é🙂")` | `"x"` |
| `trimEnd(chars = none)` | Removes whitespace or the given set of code points from the end. | `"x 🙂".trimEnd("🙂")` | `"x "` |
| `trimStart(chars = none)` | Removes whitespace or the given set of code points from the start. | `"\u{2003}x ".trimStart()` | `"x "` |
| `upper()` | Unicode uppercase text. | `"Straße".upper()` | `"STRASSE"` |

Padding repeats `fill` and takes as much of the last repetition as fits.
If the string is already wide enough, padding returns it without needing
`fill`. A negative width, count, or limit throws `Error::InvalidArgument`.
An empty fill throws the same error when padding is needed. Repetition
and padding throw that error when the result exceeds the runtime's
expansion limit.

## Splitting strings

`split(separator = none, limit = none)` gives a list of pieces. Without a
separator, it splits at runs of Unicode whitespace and skips empty pieces.
With a separator, it keeps empty pieces, including at the ends of the string.
The limit is the most pieces to give. The last piece keeps the rest of the
string, starting at the next non-whitespace character for a whitespace
split. A limit of one gives the whole string as a single piece.

| Example | Gives |
| --- | --- |
| `"a,b,c".split(",", limit = 2)` | `["a", "b,c"]` |
| `"a  b  c".split(limit = 2)` | `["a", "b  c"]` |
| `",a,,b,".split(",")` | `["", "a", "", "b", ""]` |

An empty separator or a limit below one throws `Error::InvalidArgument`.

## Lines and code points

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `codePoints()` | A list of Unicode code points as integers. | `"é🙂".codePoints()` | `[233, 128578]` |
| `lines()` | A list split at LF and CRLF, without an extra part for a final break. | `"a\r\nβ\n".lines()` | `["a", "β"]` |
| `String.fromCodePoints(points)` | A string made from the list of Unicode code points. | `String.fromCodePoints([233, 128578])` | `"é🙂"` |

`String.fromCodePoints` throws `Error::InvalidArgument` for a number
outside the Unicode range or for a surrogate code point.

## Bytes and digests

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `hash(algorithm = "sha256")` | The digest of the string's UTF-8 form, in lowercase hex. | `"abc".hash("md5")` | `"900150983cd24fb0d6963f7d28e17f72"` |
| `toBytes()` | The string's UTF-8 form. | `"é".toBytes()` | `Bytes.fromHex("c3a9")` |

See [Bytes](~gcsl2/language/bytes) for the algorithms and for reading
bytes back as text.
