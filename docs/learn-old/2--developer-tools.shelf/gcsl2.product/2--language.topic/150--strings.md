---
title: Strings
type: reference
description: How GCSL 2 writes strings, with quotes of any length, escapes,
  interpolation, multi-line text, and raw strings, and what you can do with
  a string once you have one.
related:
  - gcsl2/language/lists-and-ranges
  - gcsl2/language/expressions
  - gcsl2/language/types
  - gcsl2/language/regex
---

A `String` is Unicode text. It never changes once made: every operation on
a string gives a new one. This page lists the ways to write a string and the
operations that work on strings.

## Quotes

A string opens with one quote or with three or more, and closes with as
many:

```gcsl
"zlib"
"""say "hi" """
```

Inside a string opened with three or more quotes, a shorter run of quotes is
text, so the second string holds `say "hi" `. A run of quotes longer than the
opening one is an error: to end a string's text with a quote, escape the
quote, or open and close the string with more quotes. Two quotes on their
own, `""`, are the empty string.

## Escapes

A `\` starts an escape:

| Escape | Stands for |
|---|---|
| `\n` | A line feed |
| `\r` | A carriage return |
| `\t` | A tab |
| `\\` | A backslash |
| `\"` | A quote |
| `\u{1F600}` | The Unicode character with that code point, in hexadecimal |

A `\` at the end of a line joins the line to the next, leaving out the line
break. Any other escape is an error, whose diagnostic offers to double the
backslash.

## Interpolation

An expression in braces is interpolated: its value's text takes the place
of the braces.

```gcsl
let name = "zlib"
let jobs = 4
"building {name} with {jobs * 2} jobs"    # "building zlib with 8 jobs"
```

A value can be interpolated if its type implements
[`ToString`](~gcsl2/language/the-prelude#tostring), as strings, numbers,
and booleans do, and as a type of your own does once you write an `impl` of
`ToString` for it. The value's text is what its `toString()` gives. A
number's text is the same as its debug form: `1.5`, `2.0`, `1e16`.

Interpolating a value whose type doesn't implement `ToString`, such as an
object or a list, is an error, with a fix that shows its debug form
instead:

```text
error: this value cannot be interpolated into a string
  ╭▸ input.gcsl:2:11
  │
2 │ "config: {config}"
  │           ━━━━━━ this is an object, `{ jobs: 4 }`
  │
  ╰ note: a value can be interpolated if its type implements `ToString`, as strings, numbers and booleans do
help: to show its debug form, call `debugString()`
  ╭╴
2 │ "config: {config.debugString()}"
  ╰╴                ++++++++++++++
```

To write a brace, double it: `"{{"` is a string of one `{`, and `"}}"` a
string of one `}`. A single `}` in a string is an error, with a fix that
doubles it.

## Multi-line strings

Any string can span lines. A string whose text starts with a line break is
multi-line, and loses its indentation:

```gcsl
let script = """
    cd build
    make install
    """
```

`script` is `"cd build\nmake install"`. Three things are removed:

- the line break after the opening quotes;
- the last line break, if only spaces and tabs follow it before the closing
  quotes;
- the spaces and tabs at the start of every line that are common to all the
  lines that are not blank.

Indentation is removed from the text as written, before escapes are
replaced, so a `\t` is never taken for indentation. A line that a `\` joins
to the one before loses its indentation first.

A line break in a string is kept as written, so a file whose lines end in
`\r\n` gives strings with `\r\n` in them.

## Raw strings

A string written with `r` directly before its opening quotes is raw: a `\`
and braces are text, not escapes or interpolations.

```gcsl
r"C:\Users\{name}"    # "C:\\Users\\{{name}}"
```

A raw string still loses the indentation of a multi-line string. A raw
string can't hold its own delimiter; open it with more quotes instead:
`r"""say "hi" """`.

A name directly before a quote is always a tag. Use `re"…"` for a
regular expression. Backslashes stay in the pattern and interpolated
values match literally.

## Command arguments

Use `cmd` to build a list of arguments. It splits the literal text on
whitespace. Each interpolated value stays in its word, even an empty
string or a name containing spaces. A list of strings in a word of its
own contributes one argument per item.

```gcsl
let jobs = 4
let flags = ["-s", "install"]
let dir = "my build"
cmd"make -j{jobs} {flags} DESTDIR={dir}"
# ["make", "-j4", "-s", "install", "DESTDIR=my build"]
```

The tag builds the list without running a command. Shell operators,
quotes, and wildcards are ordinary text. To pass a single argument
containing spaces, interpolate it as in the example.

## Operations

| Operation | Gives |
|---|---|
| `a + b` | The two strings joined |
| `a == b`, `a != b` | Whether the strings have the same code points |
| `a < b`, and the other orderings | Comparison by code point |
| `s[i]` | The code point at position `i`, as a string |
| `s[a..b]` | The code points from `a` up to `b`, as a string |
| `part in s`, `part not in s` | Whether `part` appears in `s` |

`+` joins only strings: `"a" + 1` is an error. Interpolate the number
instead: `"a{1}"`.

If `+` or `join` cannot reserve the buffer for the combined text, the
program aborts with `the resulting string is too large`. Allow space for
the inputs and the result as well. The final copy into shared storage
can still exhaust the host's memory.

Comparisons look at code points alone, with no normalization or locale, so
`"Z" < "a"` is `true`.

Positions count code points, not bytes, from zero. A negative position
counts from the end: `"héllo"[1]` is `"é"`, and `"héllo"[-1]` is `"o"`. A
position past either end is an error. Slices work as they do on lists; see
[Lists and Ranges](~gcsl2/language/lists-and-ranges).

## How strings are shown

`gcsl2 run` shows a string in its debug form: in quotes, with `\`, `"`, line
breaks, tabs, and other control characters escaped, and braces doubled.
The form is a string literal that gives the same string back:

```text
"say \"hi\"\n{{name}}"
```
