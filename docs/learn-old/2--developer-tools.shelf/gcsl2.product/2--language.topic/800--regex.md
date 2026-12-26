---
title: Regular Expressions
type: concept
description: How to search for regular expressions, read captures, and
  replace matches in Unicode strings.
related:
  - gcsl2/language/strings
  - gcsl2/language/string-methods
  - gcsl2/language/errors
---

Write `re"…"` for a `Regex`. Backslashes go straight to the pattern, so
`\d` matches a digit. GCSL checks a pattern without interpolation before
the program runs.

```gcsl
let version = re"(\d+)\.(\d+)"
let line = "library 12.34"
assert line.contains(version)
assert version.find(line)?.group(1) == "12"
assert version.matches("12.34")
assert not version.matches(line)
```

Use `{name}` to insert text literally. For example, the dot in `a.b`
matches only a dot, even though a dot written directly in a pattern
matches any character except a newline. Braces in repetition counts like
`{2,4}` and character classes like `\p{Letter}` belong to the pattern.

```gcsl
let name = "a.b"
let file = re"^{name}-\d{2}\.txt$"
assert file.matches("a.b-12.txt")
assert not file.matches("axb-12.txt")
```

Import `Regex` from `"regex"` to use a string as a pattern. Pass
`ignoreCase = true` to ignore case or `multiLine = true` to let `^` and
`$` match line boundaries within the string. An invalid computed pattern,
including an interpolated one, throws `Error::Pattern` with the original
`pattern` and a `reason`.

```gcsl
import Regex from "regex"
let header = Regex("^name:", ignoreCase = true, multiLine = true)
assert header.find("id: 1\nName: kit")?.text() == "Name:"
```

## Read matches

`pattern.matches(text)` checks the whole string. `pattern.find(text)`
gives the first `Match` or `none`. `pattern.findAll(text)` gives a lazy
list of nonoverlapping matches in order, searching as you ask for more.

| Method on a match | Result |
| --- | --- |
| `text()` | The matched text. |
| `start()` | The first position, counting code points from zero. |
| `end()` | The position immediately after the match. |
| `group(0)` | The whole match. |
| `group(1)`, `group("name")` | A capture by number or name, or `none` if missing. |
| `groups()` | Captures in order from group one, including `none` for any that didn't match. |

Strings accept a pattern in `contains`, `indexOf`, `lastIndexOf`,
`startsWith`, `endsWith`, `removePrefix`, `removeSuffix`, `split`, and
`replace`. The last index is the start of the last nonoverlapping match.
To split at each match, use either `pattern.split(text)` or
`text.split(pattern)`.

## Replace matches

`pattern.replace(text, with)` accepts a template or a function. In a
template, `$1` gives the first capture, `${name}` gives the capture named
`name`, and `$$` gives one dollar sign. Use a raw string for a template
with braces so GCSL leaves them alone. A function receives each `Match`
and returns the replacement text directly.

```gcsl
let pair = re"(?P<key>\w+)=(\d+)"
assert pair.replace("count=3", r"$2 ${key}") == "3 count"
assert pair.replace("count=3", item => item.text().upper()) == "COUNT=3"
```
