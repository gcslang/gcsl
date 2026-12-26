---
title: Numbers
type: concept
description: Whole numbers of any size, floats, how the two mix, and how to divide, round and read them from text.
---

GCSL has two types of number. An `Int` is a whole number, as large as you like. A `Float` has a decimal point.

```gcsl
2 ** 100  # 1267650600228229401496703205376
0.1 + 0.2  # 0.30000000000000004
```

A `Float` is the 64-bit \kind that most languages have, so it can't hold every decimal fraction exactly. An `Int` is
always exact.

## Write a number

```gcsl
1_000_000  # 1000000
0xFF  # 255
1.5e3  # 1500.0
```

Underscores only make a number easier to read. `0x`, `0o` and `0b` start a number in base 16, 8 or 2. A float needs a
digit on each side of the point, so write `0.5` and not `.5`.

## Do arithmetic

The operators need a space on each side. A name can have a `-` or `+` in it, so `a-b` is one name and `a - b` is a
subtraction.

```gcsl
7 / 2  # 3.5
6 / 2  # 3.0
7 // 2  # 3
7 % 2  # 1
```

**`/` always gives a float**, even when the answer is whole. Use `//` when you want a whole number: it rounds down. `%`
gives what is left over.

Rounding down means towards the smaller number, which matters below zero:

```gcsl
-7 // 2  # -4
-7 % 2  # 1
```

If one side is a float, so is the answer: `1 + 2.0` is `3.0`. Dividing by zero is an error, for floats too. GCSL has no
infinity and no "not a number".

## Compare them

```gcsl
1 == 1.0  # true
0 <= 5 < 10  # true
```

Ints and floats compare by value. Comparisons that point the same way can be chained, which is the easy way to check
that something is in a range.

## Round one

```gcsl
3.7.round()  # 4
3.7.floor()  # 3
3.14159.roundTo(2)  # 3.14
```

`round`, `floor`, `ceil` and `truncate` give an `Int`. `round` takes halves away from zero, so 2.5 becomes 3 and -2.5
becomes -3. `roundTo` keeps some decimal places and gives a `Float`.

## Read one from text

```gcsl
Int.parse("42")  # 42
Int.parse("ff", radix = 16)  # 255
Float.parse("2.5")  # 2.5
```

The text has to be a number and nothing else, or `parse` fails. To use something else instead, [catch the
failure](~gcsl/errors/throw-and-catch):

```gcsl
try Int.parse("lots") catch 7  # 7
```

To go the other way, put the number in a string: `"{42}"`.

[The number methods](~gcsl/built-in-methods/numbers) has the rest, from square roots to working with bits.
