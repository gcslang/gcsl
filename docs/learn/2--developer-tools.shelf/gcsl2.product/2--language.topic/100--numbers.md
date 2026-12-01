---
title: Numbers
type: concept
description: How GCSL 2's integers and floats work, how they mix in
  arithmetic, why a float is always finite, and why integers have a size
  limit.
related:
  - gcsl2/language/expressions
  - gcsl2/getting-started/running-programs
---

GCSL 2 has two kinds of number: `Int`, an exact integer, and `Float`, a
64-bit floating-point number. If you have used Python, their arithmetic will
be familiar; the differences are that a float is always finite and that an
integer has a size limit.

## Integers

An `Int` is exact. It grows as large as its value needs, so arithmetic on
integers never overflows or wraps around:

```gcsl
2 ** 100    # 1267650600228229401496703205376
```

`+`, `-`, `*`, `//`, `%`, and `**` on two integers give an integer. `//` is
floor division: it rounds the quotient down, toward negative infinity, and
`%` gives the matching remainder, which has the sign of the divisor:

```gcsl
-7 // 2     # -4
-7 % 2      # 1
7 % -2      # -1
```

An integer can't be raised to a negative power, because the result is a
fraction. The type of every expression is decided before the program runs,
from the types of its operands alone, so `**` on two integers always has to
give an integer. Raise a float instead: `2.0 ** -1` is `0.5`.

## The size limit

An integer can have at most 1,048,576 bits, which is about 315,000 decimal
digits. An operation whose result would be larger is an abort, which no
`catch` can catch: see [Errors](~gcsl2/language/errors#aborts). The limit
keeps a single operation, such as `2 ** 10 ** 9`, from taking all of the
memory and time a program has. At the limit, every operation, including
printing the value, still finishes in a fraction of a second.

## Floats

A `Float` is a 64-bit IEEE 754 floating-point number. Like any binary
floating-point number, it holds most decimal fractions only approximately:

```gcsl
0.1 + 0.2   # 0.30000000000000004
```

A float is always finite. Arithmetic that would give infinity or an
undefined result throws an [error](~gcsl2/language/errors) instead,
`Error::NotFinite`, or `Error::DivisionByZero` for a division:

- a result too large to represent, such as `1e308 * 10`
- division, floor division, or remainder by zero
- zero raised to a negative power
- a negative number raised to a power that is not a whole number

Because no float is infinite or undefined, every float equals itself and
any two floats can be ordered. A mistake surfaces where it happens, rather
than traveling through the program as an infinity.

## Mixing integers and floats

When an operator has an integer on one side and a float on the other, the
integer is converted to the nearest float, and the result is a float:

```gcsl
1 + 2.5     # 3.5
7 // 2.0    # 3.0
```

An integer too large for any float, such as `2 ** 1024`, can't be converted,
and using it with a float is an error.

A value of type `Int | Float`, which can be either, is converted the same
way when it's an integer, so arithmetic on it gives a float:

```gcsl
let size = if true { 2 } else { 2.5 }
size * 2    # 4.0
```

`/` is true division. It always gives a float, even for two integers:

```gcsl
6 / 3       # 2.0
1 / 3       # 0.3333333333333333
```

Dividing two integers gives the float nearest to the exact quotient, however
large the integers are.

Comparisons are exact and never convert. An integer and a float compare by
their true values, so `2 ** 53 + 1 > 9007199254740992.0` is `true`, though
converting the integer would round it to the float it is compared with. A
value of type `Int | Float` compares the same way, whichever it is, and
`-` negates it without converting it:

```gcsl
let size = if true { 2 } else { 2.5 }
[size < 2.5, -size]    # [true, -2]
```

## How floats are shown

A float is shown as the shortest text that reads back as the same float. A
whole number keeps its `.0`, and a very large or small number uses an
exponent: `1e16`, `1e-5`. Each form is also a valid float literal.
