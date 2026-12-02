---
title: Statements and Lines
type: reference
description: How GCSL 2 separates statements with line breaks and semicolons,
  when a statement goes on to the next line, how far an unfinished
  statement reaches, and which statements are errors because they would do
  nothing.
related:
  - gcsl2/language/bindings
  - gcsl2/language/objects
  - gcsl2/language/expressions
---

A file, like a block, is a sequence of statements. A statement is a
declaration, an assignment, a spread, or an expression. See
[Bindings](~gcsl2/language/bindings) and [Objects](~gcsl2/language/objects).

## Separating statements

A line break ends a statement, so most statements need no punctuation:

```gcsl
width = 3
height = 4
```

`;` separates statements on one line:

```gcsl
size = { width = 3; height = 4 }
```

`,` doesn't separate statements: it separates the items of a list. A `,`
between statements is an error, with a fix that replaces it with `;`.

## Statements across lines

A line break doesn't end a statement when the statement clearly goes on.
That is the case when any of these holds:

| Where | What |
|---|---|
| The line ends with | an operator, `=`, `:=`, a compound assignment, `not`, or `\` |
| The next line starts with | `*`, `/`, `//`, `%`, `**`, a comparison, `and`, `or`, `.`, `else`, `catch`, or a closing bracket |
| The line break is inside | `(` or `[` |

A declaration's `=` or `:` can also start the line after its name, as in
`let width` followed by `= 3` on the next line.

```gcsl
total = base +
    extra
ready = loaded
    and checked
name = config
    .package
    .name
```

Inside `{`, line breaks separate statements again, even within parentheses.

A line that starts with `[` starts a new statement, which makes a list, so
the `[` of an index must be on the same line as what it indexes. A line
that starts with `else` continues the `if` above it, and one that starts
with `catch` continues the `try` above it.

### `+` and `-` at the start of a line

A line that starts with `-` starts a new statement, because `-` can begin
one, as a negation. A line that starts with `+` does too, for the same rule
to hold for both. To continue a sum or difference on the next line, end the
line with the operator, or use parentheses:

```gcsl
total = base -
    discount
total = (base
    - discount)
```

A statement that starts with `+` is an error. One that starts with `-` is
usually an unused value, which is an error too. Both diagnostics offer to
move the operator to the end of the line before.

### A dot at the end of a line

A line that ends with `.`, `?.` or `::` doesn't continue, even inside `(`
or `[`. The name on the next line is never the field or member the dot
reads. To split a chain over lines, start each line with the dot:

```gcsl
names = packages
    .filter(p => p.enabled)
    .map(p => p.name)
```

A dot at the end of a line is an error, and the next line is a statement of
its own. If the next line starts with a name, the diagnostic offers to move
the dot to the start of that line:

```text
error: expected a field name after `.`
  ╭▸ input.gcsl:1:15
  │
1 │ name = config.
  │               ━
  │
  ╰ help: a field access is written with the dot on the line of the name
help: move the `.` to the start of the next line
  ╭╴
1 ± name = config
2 ±     .package
  ╰╴
```

This keeps code below a dot as it was while you type. When you type
`config.` on a line above other code, an editor completes the field's name
instead of taking the first name on the next line as the field.

### `\`

`\` at the end of a line continues the statement onto the next, whatever
the rule above would do. Only a comment can follow it on its line:

```gcsl
total = base \    # continued
    + extra
```

## Unfinished statements

A statement left unfinished is an error, but only that statement is: the
statements and declarations after it are read as they would be if it were
finished. So while you type, an editor can still show and check the rest of
the file. A missing part is reported where it belongs, at the end of the
line if nothing more is on it:

```text
error: expected `)`
  ╭▸ input.gcsl:2:23
  │
2 │     let x = compute(1,
  │                    ┬  ━
  │                    │
  ╰╴                   to close this
```

These end a bracket that isn't closed yet, with an error, though line
breaks inside `(` and `[` don't end statements:

- a closing bracket that belongs to a bracket around it, such as the `}`
  of the block a call is in;
- inside `(`, `[` or `<`, a line that starts with `fn`, `let`, `mut`, or a
  `type`, `impl`, `import` or `export` declaration, none of which can be
  part of an expression;
- if nothing closes the bracket, a line indented no further than the line
  the bracket opened on.

Indentation means nothing in correct code. It is only used to find where a
bracket that nothing closes should have ended.

A string can span lines, so a quote left open would make the rest of the
file text. Instead, if a string is never closed, one string is taken to end
with its line, and the rest of the file is read as code. Quotes pair up
wherever they are, so that string is a guess: the first string opened with
one quote that spans lines, if every string then closes and no other opened
with one quote spans lines, and otherwise the string left open at the end
of the file.

## Statements that would do nothing

An expression on its own does nothing unless it is its block's value. GCSL
2 only computes values that are needed, so such an expression would never
even be computed. It is an error:

```text
error: this value is never used
  ╭▸ input.gcsl:2:1
  │
2 │ width * 2
  │ ━━━━━━━━━
  │
  ╰ note: it has no effect, so it would never be computed
```

An ordered statement, such as a call of a function declared with `->`,
isn't reported: it runs where it is written, whether or not anything uses
its value. See
[Unordered and ordered functions](~gcsl2/language/functions#how-ordered-code-runs).

The last expression of a block that declares no fields is its value, and
isn't reported. In a block that declares fields, the object of its fields is
its value, so even its last expression is reported.

An `if`, `match`, `for`, or `while` used as a statement isn't reported if
it changes a binding from outside it, or holds a `break` or `continue` of
the loop it is in. That is what it is there for:

```gcsl
mut jobs = 1
if true { jobs := 8 }
```

A statement that can throw, and gives `{}` or is an `if`, `for`, `while`,
or `match`, isn't reported either. It is a guard: it is there for the check
it makes, and it runs before its block gives its value. An `assert` is one:

```gcsl
fn half(n: Int): Int {
    assert n % 2 == 0
    n // 2
}

half(10)    # 5
```

See [Assertions and Guards](~gcsl2/language/assertions-and-guards).
