---
title: Expressions
type: reference
description: The literals, comments, operators, precedence, and comparison
  rules of GCSL 2's expressions, and the limit on how deeply they nest.
related:
  - gcsl2/language/numbers
  - gcsl2/getting-started/evaluating-expressions
---

An expression combines literals with operators to compute a value. This page
lists the forms an expression can take. [Numbers](~gcsl2/language/numbers)
explains how the arithmetic behaves.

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
| `==` `!=` `<` `<=` `>` `>=` | Comparison | Can't be chained |
| `+` `-` | Addition, subtraction | Left to right |
| `*` `/` `//` `%` | Multiplication, true division, floor division, remainder | Left to right |
| `-` before an operand | Negation | |
| `**` | Power | Right to left |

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

A comparison can't be chained: `1 < 2 < 3` is an error. Compare each pair
of values separately.

## Nesting

An expression can nest at most 512 levels deep. Parentheses, negation, and
each operator in a chain of operators count as a level. An expression nested
more deeply is refused with one diagnostic. The limit keeps any expression
from exhausting the resources needed to check or run it.
