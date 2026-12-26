---
title: Numbers
type: reference
description: Every method that whole numbers, decimals and ranges have.
---

`Int` is a whole number of any size, and `Float` is a decimal. [Numbers](~gcsl/values/numbers) explains how they mix.

## Any number

```gcsl
5.min(3)  # 3
5.max(3)  # 5
99.clamp(0, 10)  # 10
(-4.5).abs()  # 4.5
(-4.5).sign()  # -1
3.toFloat()  # 3.0
```

`clamp` keeps a number between two others.

## Round a decimal

Each gives an `Int`, except `roundTo`:

```gcsl
2.5.round()  # 3
2.9.floor()  # 2
2.1.ceil()  # 3
(-2.9).truncate()  # -2
2.345.roundTo(1)  # 2.3
7.0.isWhole()  # true
```

`round` takes a half away from zero, so `(-2.5).round()` is -3. `floor` rounds down, `ceil` rounds up, and `truncate`
drops the decimals.

## Whole numbers only

```gcsl
6.isEven()  # true
6.isOdd()  # false
12.bitAnd(10)  # 8
12.bitOr(10)  # 14
12.bitXor(10)  # 6
1.shiftLeft(4)  # 16
256.shiftRight(4)  # 16
```

## Read a number from text

```gcsl
Int.parse("42")  # 42
Int.parse("ff", radix = 16)  # 255
Float.parse("2.5")  # 2.5
```

Text that isn't a number throws an `Error::Parse`.

## Mathematics

These take any number and give a `Float`. Angles are in radians.

```gcsl
2.sqrt()  # 1.4142135623730951
8.log(2)  # 3.0
1.exp()  # 2.718281828459045
Float.e.ln()  # 1.0
Float.pi  # 3.141592653589793
(Float.pi / 2).sin()  # 1.0
```

There are also `cos`, `tan`, `asin`, `acos` and `atan`, and `y.atan2(x)` for the angle of a point. One with no answer,
such as `(-1).sqrt()`, throws an `Error::Domain`.

## Ranges

A range has [every list method](~gcsl/built-in-methods/lists) as well as these:

```gcsl
(0..10).step(3).toList()  # [0, 3, 6, 9]
(10..0).step(-5).toList()  # [10, 5]
(0..10).len()  # 10
3 in 0..10  # true
(2..=5).start()  # 2
(2..=5).end()  # 5
(2..=5).includesEnd()  # true
```

A slice's range can leave out an end, as in `text[2..]`. `hasStart()` and `hasEnd()` say whether it did.
