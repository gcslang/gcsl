---
title: Expressions
type: reference
description: The literals, names, fields, comments, operators, precedence,
  comparison chains, and logical operators of GCSL 2's expressions, and the
  limit on how deeply they nest.
related:
  - gcsl2/language/numbers
  - gcsl2/language/bindings
  - gcsl2/language/objects
---

An expression combines literals, names, and blocks with operators to compute
a value. This page lists the forms an expression can take.
[Numbers](~gcsl2/language/numbers) explains how the arithmetic behaves, and
[Objects](~gcsl2/language/objects) explains blocks.

## Literals

**Integers** are written in decimal, or in another base after a lowercase
prefix:

| Form | Example | Value |
|---|---|---|
| Decimal | `255` | 255 |
| Hexadecimal, after `0x` | `0xFF` | 255 |
| Octal, after `0o` | `0o377` | 255 |
| Binary, after `0b` | `0b1111_1111` | 255 |

A decimal integer other than zero can't start with `0`, so that `017` is
never mistaken for an octal number.

**Floats** have digits on both sides of a decimal point, an exponent, or
both: `1.5`, `1e9`, `2.5e-3`. A float literal too large to represent, such
as `1e400`, is an error. One too small rounds to `0.0`.

**Booleans** are `true` and `false`.

In any number, `_` can separate digits to make the number easier to read:
`1_000_000`. It must sit between two digits, one at a time, or directly
after a base prefix, as in `0x_FF`. Hexadecimal digits can be written in
either case.

## Names and fields

A name refers to a binding, such as `width`. See
[Bindings](~gcsl2/language/bindings) for how names are written and what
they refer to.

`.` reads a field of an object: `config.version`. It binds more tightly than
any operator, so `-size.width` negates the field, and `a.b.c` reads `c` from
`a.b`. A field can be read on a new line, which suits a long chain:

```gcsl
config
    .window
    .width
```

## Blocks

Statements in braces form a block, which is an expression. A block that
declares fields gives an object of them; otherwise it gives the value of its
last expression:

```gcsl
{ width = 3; height = 4 }    # an object
{ let t = 2; t * t }         # 4
```

[Objects](~gcsl2/language/objects) explains blocks in full.

## Comments

A `#` starts a comment, which runs to the end of the line:

```gcsl
1 + 2  # three
```

The exception is `#[`, which is reserved for properties and never starts a
comment.

## Operators

From the loosest binding to the tightest:

| Operators | Meaning | Grouping |
|---|---|---|
| `or` | Either is true | Left to right |
| `and` | Both are true | Left to right |
| `not` | Negation of a boolean | |
| `==` `!=` `<` `<=` `>` `>=` | Comparison | Chains, in one direction |
| `+` `-` | Addition, subtraction | Left to right |
| `*` `/` `//` `%` | Multiplication, true division, floor division, remainder | Left to right |
| `-` before an operand | Negation | |
| `**` | Power | Right to left |
| `.` | Field of an object | Left to right |

Every operator between two operands needs a space on each side: write
`1 + 2`, not `1+2`. A name can contain `-` and `+`, as in `zlib-ng-devel` or
`build-essentials-c++`, so the spaces are what make `a - b` a subtraction
and `a-b` a name. An operator without them is an error, whose diagnostic
offers the spaced form as a fix. A `-` before its operand is negation and
needs no space: `-x`.

Parentheses override the order: `(1 + 2) * 3` is `9`.

`**` binds more tightly than a `-` written before it, so `-2 ** 2` is `-4`.
Write `(-2) ** 2` to square a negative number. The exponent can itself be
negated: `2.0 ** -1` is `0.5`.

Right-to-left grouping means `2 ** 3 ** 2` is `2 ** 9`, which is `512`.

## Comparisons

A comparison gives a `Bool`.

- Numbers of either kind compare with each other by their exact values.
- Booleans compare with booleans, for equality only: `==` and `!=`.
- A number never equals a boolean. Comparing one with the other is an
  error, not `false`.
- Objects can't be compared yet. Comparing objects arrives with the design
  of object types.

Comparisons that point the same way can be chained, which is the natural
way to check a range:

```gcsl
0 <= i < n    # 0 <= i and i < n
```

A chain is true if each comparison in it is. Each value in the chain is
computed once, and the chain stops at the first false comparison. Only `<`
with `<=`, or `>` with `>=`, can be chained. A chain that points both ways,
such as `a < b > c`, or that contains `==` or `!=`, is an error, because it
reads as saying more than it does: `a != b != c` doesn't mean that all
three differ. Compare each pair separately, and join the comparisons with
`and`.

## Logical operators

`and`, `or`, and `not` work on booleans only. A number is never treated as
true or false, so `1 and true` is an error.

`and` and `or` compute their second operand only when the result depends on
it. In `false and x`, `x` is never computed, so an expression that would
fail there doesn't:

```gcsl
false and 1 // 0 == 0    # false
```

`not` binds more loosely than a comparison, so `not a == b` means
`not (a == b)`.

## Nesting

An expression can nest at most 512 levels deep. Blocks, parentheses,
negation, field reads, and each operator in a run of operators count as a
level. Statements one after another don't nest, so a file can be as long as
it needs to be. An expression nested
more deeply is refused with one diagnostic. The limit keeps any expression
from exhausting the resources needed to check or run it.
