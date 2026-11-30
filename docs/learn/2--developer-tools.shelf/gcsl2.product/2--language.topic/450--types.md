---
title: Types
type: concept
description: How GCSL 2 types values as sets, what none, unions, and literal
  types are, when a literal's type widens, and how is, ==, and match narrow
  a value's type.
related:
  - gcsl2/language/if-and-match
  - gcsl2/language/bindings
  - gcsl2/language/expressions
---

Every expression in GCSL 2 has a type, worked out before the program runs.
A type is a set of values, and an operation is allowed only if it works on
every value its operands' types hold. That is how mistakes such as adding a
number to a boolean are found without running anything.

## The types

| Type | Values |
|---|---|
| `Int` | Integers of any size. See [Numbers](~gcsl2/language/numbers). |
| `Float` | 64-bit floating-point numbers, always finite |
| `Bool` | `true` and `false` |
| `String` | Unicode text. See [Strings](~gcsl2/language/strings). |
| `None` | The single value `none` |
| `List<T>` | Lists of `T`. See [Lists and Ranges](~gcsl2/language/lists-and-ranges). |
| A range | Ranges of integers, such as `0..10` |
| `{ a: Int; b: Bool }` | Objects with those fields. See [Objects](~gcsl2/language/objects). |

A binding's type can be written after its name, as in `let ratio: Float =
1`. The types that can be written there are `Int`, `Float`, `Bool`,
`String`, and `None`.

## `none` and `{}`

`none` is a value that stands for something missing, such as an item that
was not found. Its type, `None`, holds nothing else.

`{}`, the empty object, is different: it is the value of a block that has
nothing to give, such as an `if` whose condition is false and that has no
`else`. A program whose value is `{}` shows nothing.

## Unions

A union, written `A | B`, holds the values of both types. An `if` whose
branches give different types has their union:

```gcsl
let found = if true { 3 } else { none }    # Int | None
```

A union allows only what every one of its members allows. `found + 1` is an
error, because `none + 1` would be. To use `found` as a number, first check
that it is one; see [Narrowing](#narrowing) below.

A union is kept simple while the checker works: `1 | Int` is `Int`, and
`true | false` is `Bool`.

## Literal types

A literal is a type of its own, holding only that value: `"debug"`, `1`,
and `true` are types. `let` keeps the type of a literal exact, because the
binding can't change:

```gcsl
let mode = if true { "debug" } else { "release" }    # "debug" | "release"
```

Knowing the exact values lets `match` check that every one is handled, and
warn about an arm that can never run. See
[If and Match](~gcsl2/language/if-and-match).

Where a value is meant to change, or to be one of many, its literal type
widens to the type it belongs to:

- a `mut` binding: after `let mut n = 1`, `n` is an `Int`;
- a field: after `size = 4`, `size` is an `Int`;
- a list's items: `["a", "b"]` is a `List<String>`.

A literal type can be used wherever its wider type can: `1` is an `Int` to
arithmetic, and `"debug" | "release"` is a `String` to `+`. Comparing two
different literals with `==` is allowed, and gives `false`.

Literal types exist for integers, strings, and booleans. Floats have no
literal types.

## Narrowing

A condition that tests a binding tells the code it guards what the
binding's type is there. The type is narrowed:

```gcsl
let found = if true { 3 } else { none }
let next = if found != none { found + 1 } else { 0 }    # 4
```

Inside the first branch, `found` is an `Int`, so `found + 1` is allowed. In
the `else` branch it is `None`.

These conditions narrow a binding written as a name:

| Condition | When true | When false |
|---|---|---|
| `x is T` | `x` is in `T` | `x` is not in `T` |
| `x == literal` | `x` is that value | `x` is not that value |
| `x != literal` | `x` is not that value | `x` is that value |

`literal` can be a number, a string without interpolations, `true`,
`false`, or `none`, on either side of the comparison. `not` swaps what a
condition tells. In `a and b`, what `a` tells when true holds while `b` is
checked, and in `a or b`, what `a` tells when false does:

```gcsl
let found = if true { 3 } else { none }
found is Int and found > 2    # true
```

The arms of a `match` narrow the matched name the same way. After an `if`
whose branch always leaves a loop, what the other branch was told holds
for the rest of the block.

Narrowing lasts as long as the binding keeps its value. Assigning to the
binding ends it.

## `is`

`x is T` tests whether `x`'s value is in the type `T`. `T` is a type name,
a literal, or a union of them:

```gcsl
let found = if true { 3 } else { none }
found is Int | String    # true
```

A test looks at the value alone: `1 is Float` is `false`, though `1` can be
used where a `Float` is expected.
