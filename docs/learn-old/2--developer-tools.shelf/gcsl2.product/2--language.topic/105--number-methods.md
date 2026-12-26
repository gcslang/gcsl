---
title: Number Methods
type: reference
description: Methods for comparing, rounding and parsing numbers, with mathematical and bitwise operations.
related:
  - gcsl2/language/numbers
  - gcsl2/language/string-methods
---

Number methods work on `Int` and `Float` values. Use them to compare
numbers, round to an integer, or calculate a result such as a square root.

## Integers and floats

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `abs()` | The absolute value, of the same type. | `(-2.5).abs()` | `2.5` |
| `clamp(low, high)` | The value kept between the two bounds, of the same type. | `8.clamp(1, 5)` | `5` |
| `compare(other)` | `-1`, `0`, or `1` according to numerical order. | `2.compare(2.0)` | `0` |
| `max(other)` | The larger value, of the same type. | `2.max(5)` | `5` |
| `min(other)` | The smaller value, of the same type. | `2.5.min(3.5)` | `2.5` |
| `sign()` | An `Int` giving the sign as `-1`, `0`, or `1`. | `(-0.5).sign()` | `-1` |
| `toFloat()` | The value as a `Float`. | `8.toFloat()` | `8.0` |

`clamp` throws `Error::InvalidArgument` if `low` is greater than
`high`. The receiver of `abs` needs a known numeric type so the checker
can give its result type.

## Mathematical functions

These methods take angles in radians and give `Float` results.
`Error::Domain` means the operation or the conversion to `Float` has no
finite result. For `log`, the base must be positive and different from
one.

Use `Float.pi` for π and `Float.e` for the base of the natural logarithm.

| Value | Example | Gives |
| --- | --- | --- |
| `Float.e` | `Float.e` | `2.718281828459045` |
| `Float.pi` | `Float.pi` | `3.141592653589793` |

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `acos()` | Arc cosine, defined from `-1` to `1`. | `1.acos()` | `0.0` |
| `asin()` | Arc sine, defined from `-1` to `1`. | `0.asin()` | `0.0` |
| `atan()` | Arc tangent. | `0.atan()` | `0.0` |
| `atan2(x)` | Angle for the receiver's `y` and the given `x`. | `0.atan2(1)` | `0.0` |
| `cos()` | Cosine. | `0.cos()` | `1.0` |
| `exp()` | The number e raised to the given power. | `0.exp()` | `1.0` |
| `ln()` | Natural logarithm, defined for positive numbers. | `1.ln()` | `0.0` |
| `log(base)` | Logarithm of a positive number in the given base. | `8.log(2)` | `3.0` |
| `sin()` | Sine. | `0.sin()` | `0.0` |
| `sqrt()` | Square root of a nonnegative number. | `4.sqrt()` | `2.0` |
| `tan()` | Tangent. | `0.tan()` | `0.0` |

## Rounding a float

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `ceil()` | The integer rounded toward positive infinity. | `(-1.25).ceil()` | `-1` |
| `floor()` | The integer rounded toward negative infinity. | `(-1.25).floor()` | `-2` |
| `isWhole()` | Whether the float has no fractional part. | `2.0.isWhole()` | `true` |
| `round()` | The nearest integer, with halves going away from zero. | `(-1.5).round()` | `-2` |
| `roundTo(places)` | A float rounded to the given decimal places, with halves going away from zero. | `1.125.roundTo(2)` | `1.13` |
| `truncate()` | The integer rounded toward zero. | `(-1.5).truncate()` | `-1` |

A negative `places` rounds to tens, hundreds and higher powers of ten.
`roundTo` rounds the stored number and throws `Error::Domain` if the
result would be infinite.

## Integer operations

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `bitAnd(other)` | The bitwise AND of two integers. | `13.bitAnd(6)` | `4` |
| `bitOr(other)` | The bitwise OR of two integers. | `13.bitOr(6)` | `15` |
| `bitXor(other)` | The bitwise exclusive OR of two integers. | `13.bitXor(6)` | `11` |
| `isEven()` | Whether the integer is even. | `(-2).isEven()` | `true` |
| `isOdd()` | Whether the integer is odd. | `(-3).isOdd()` | `true` |
| `shiftLeft(count)` | The integer shifted left by `count` bits. | `3.shiftLeft(4)` | `48` |
| `shiftRight(count)` | The integer shifted right with its sign extended. | `(-13).shiftRight(2)` | `-4` |

A negative shift count throws `Error::InvalidArgument`. A bitwise
result that exceeds the runtime's integer size limit throws
`Error::Domain`.

## Reading numbers from text

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `Float.parse(text)` | A finite float read from decimal text. | `Float.parse("1.25e2")` | `125.0` |
| `Int.parse(text, radix = 10)` | An integer read in radix 2 through 36. | `Int.parse("FF", radix = 16)` | `255` |

Both methods accept a leading sign. They require the whole string to
describe the number, without spaces, separators or radix prefixes.
An invalid number or radix throws `Error::Parse`.
