---
title: Statements and Lines
type: reference
description: How GCSL 2 separates statements with line breaks and semicolons,
  when a statement goes on to the next line, and which statements are
  errors because they would do nothing.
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
| The next line starts with | `*`, `/`, `//`, `%`, `**`, a comparison, `and`, `or`, `.`, or a closing bracket |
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
that starts with `else` is an error: `else` must follow the `}` of its `if`
on the same line, and the diagnostic offers to join the lines.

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

### `\`

`\` at the end of a line continues the statement onto the next, whatever
the rule above would do. Only a comment can follow it on its line:

```gcsl
total = base \    # continued
    + extra
```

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
