---
title: Regular expressions
type: reference
description: Find, check and replace text that fits a pattern.
---

Write a pattern as `re"…"`. You can give it to most of the methods that look for text:

```gcsl
"IMG_2041.jpg".contains(re"\d{4}")  # true
"IMG_2041.jpg".indexOf(re"\d")  # 4
"IMG_2041.jpg".replace(re"\d+", "N")  # "IMG_N.jpg"
"photos, music;tv".split(re"[,;]\s*")  # ["photos", "music", "tv"]
"IMG_2041.jpg".removePrefix(re"[A-Z]+_")  # "2041.jpg"
```

It also works with `startsWith`, `endsWith`, `lastIndexOf` and `removeSuffix`.

In a pattern, a backslash is only ever for the pattern. GCSL checks the pattern before the program runs.

## Read what it found

`find` gives the first match, or `none`. Parentheses mark the parts that you want:

```gcsl
let name = re"(?<kind>[A-Z]+)_(\d+)"
let found = name.find("holiday/IMG_2041.jpg")

[found?.text(), found?.group("kind"), found?.group(2)]
```

```gcsl result
["IMG_2041", "IMG", "2041"]
```

| On a pattern | What it gives |
| --- | --- |
| `matches(text)` | Whether the *whole* text fits |
| `find(text)`, `findAll(text)` | The first match, or a list of them all |
| `replace(text, with)` | The text with every match replaced |
| `split(text)` | The pieces between the matches |

| On a match | What it gives |
| --- | --- |
| `text()` | What matched |
| `group(1)`, `group("name")` | One of its parts, or `none` |
| `groups()` | All of its parts |
| `start()`, `end()` | Where it is in the text |

## Replace with parts of the match

`$1` stands for the first part, and `${name}` for one with a name. Or give a function that takes the match:

```gcsl
let size = re"(\d+)x(\d+)"

[
    size.replace("1920x1080", "$2 by $1"),
    size.replace("1920x1080", found => found.text().replace("x", "*")),
]
```

```gcsl result
["1080 by 1920", "1920*1080"]
```

Write `$$` for a dollar sign. Use `r"…"` around a replacement with `${name}` in it, so that GCSL leaves the braces
alone.

## Patterns made from values

Put a value in with `{…}`. It's matched exactly as it is, even if it has a `.` or a `*` in it:

```gcsl
let folder = "holiday.2025"
let photo = re"^{folder}/.*\.jpg$"

[photo.matches("holiday.2025/beach.jpg"), photo.matches("holidayX2025/beach.jpg")]
```

```gcsl result
[true, false]
```

Braces that the pattern needs for itself, as in `\d{4}`, are left alone.

If the pattern itself comes from somewhere else, import `Regex`:

```gcsl
import Regex from "regex"

let wanted = Regex("^img_", ignoreCase = true)
wanted.find("IMG_2041.jpg")?.text()
```

```gcsl result
"IMG_"
```

A pattern that isn't valid throws an `Error::Pattern`. `multiLine = true` makes `^` and `$` match at every line.

## What a pattern can hold

It's the syntax of [Rust's `regex` library](https://docs.rs/regex/latest/regex/#syntax). That has almost everything that
you may know from elsewhere, except for looking ahead or behind and for repeating an earlier part. In return, no pattern
can take forever.
