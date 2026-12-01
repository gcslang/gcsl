---
title: Types
type: concept
description: How GCSL 2 types values as sets, what none, unions, and literal
  types are, why an inferred type never constrains, when a literal's type
  widens, and how is, ==, and match narrow a value's type.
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
nothing to give, such as one that only changes bindings, and of a loop
whose body gives `{}`. A program whose value is `{}` shows nothing.

## Unions

A union, written `A | B`, holds the values of both types. An `if` whose
branches give different types has their union:

```gcsl
let found = if true { 3 } else { none }    # 3 | None
```

A union allows only what every one of its members allows. `found + 1` is an
error, because `none + 1` would be. To use `found` as a number, first check
that it is one; see [Narrowing](#narrowing) below.

A union is kept simple while the checker works: `1 | Int` is `Int`, and
`true | false` is `Bool`.

A union of objects that have the same fields, in the same order, can be
used as one object whose fields have the union of their types:

```gcsl
let mirrored = false
let source = if mirrored { { kind = "git" } } else { { kind = "tarball" } }
source.kind    # "tarball", of the type "git" | "tarball"
```

## Literal types

A literal is a type of its own, holding only that value: `"debug"`, `1`,
and `true` are types. A type that is worked out, rather than written, keeps
its literal types, including those of an object's fields:

```gcsl
let source = { kind = "git"; jobs = 4 }    # { kind: "git"; jobs: 4 }
match source.kind {
    "git" => "clone"
}
```

Knowing the exact values lets `match` check that every one is handled:
`source.kind` can only be `"git"`, so one arm is enough. See
[If and Match](~gcsl2/language/if-and-match).

Literal types widen to the type they belong to where a value stands for
many values:

- a list's items: `["a", "b"]` is a `List<String>`;
- a binding a loop changes: after the loop, its type is widened, as
  [Bindings](~gcsl2/language/bindings) explains.

A field replaced by a spread is checked against its widened type, so
`mode = "release"` can replace `mode = "debug"`. See
[Objects](~gcsl2/language/objects).

A literal type can be used wherever its wider type can: `1` is an `Int` to
arithmetic, and `"debug" | "release"` is a `String` to `+`. Comparing two
different literals with `==` is allowed, and gives `false`.

Literal types exist for integers, strings, and booleans. Floats have no
literal types.

## An inferred type never constrains

A type that is written, such as `Int` in `let mut count: Int = 0`,
constrains what the binding can hold. A type that is worked out never
does. It describes the value, but code is never rejected because the value
happens to be more exact than the code allows for:

- a `mut` binding without a written type can be given a value of any
  type, and takes that type; see [Bindings](~gcsl2/language/bindings);
- `match` doesn't warn about an arm when the only reason the arm can't run
  is a literal type that was worked out, so
  `let n = 5; match n { 1 | 2 => "low"; else => "high" }` is accepted;
- code that can't run, because a value has been narrowed to no type at
  all, isn't checked; see [Narrowing](#narrowing).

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

A value narrowed to nothing, as `port` is when it is always `none` but the
code tests for something else, has the type `Never`. Code that uses it
never runs, so it isn't checked:

```gcsl
let port = none
let url = if port == none { "http://example.com" } else { "http://example.com:{port}" }
url    # "http://example.com"
```

The `else` branch is there for a `port` that a later version of the
program might set.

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
