---
title: Types as Values
type: concept
description: How GCSL 2 types are values that can be held, passed, compared,
  and tested against, how to write one as a value, what Type, Type<X>, and
  typeof mean, and how a function is attached to a type's name.
related:
  - gcsl2/language/types
  - gcsl2/language/declaring-types
  - gcsl2/language/enums
---

A type is a value like any other. It can be held in a binding, passed to a
function, compared with `==`, and used after `is` to test a value against
it:

```gcsl
fn holds(value: Any, ty: Type): Bool { value is ty }
[holds(1, Int), holds("a", Int), holds([1, 2], List<Int>)]    # [true, false, true]
```

## Writing a type as a value

A type's name is a value wherever a value can be written: `Int`,
`String`, a declared type's name, or an enum's member such as
`Toolchain::C`. So are a name given types, such as `List<Int>`, and a
union of these, such as `Int | String`.

Any other type is written as a value after `type`: `type { width: Int }`,
`type [Int, Int]`, `type 3`, or `type (Int): Int`. `type` takes the whole
type after it, so `type 1 | 2` is the union of the two literal types.

A type is shown as it is written:

```gcsl
[Int, List<String>, Int | None, type { width: Int }, type "debug"]    # [Int, List<String>, Int | None, { width: Int }, "debug"]
```

`List` alone, or a declared type that takes types without them, isn't a
type, so it isn't a value either, except before a dot, where a call
through it finds them from its value. A type before a dot reaches its
static functions and the methods of its values, not methods of the type
value itself, so `Int.debugString()` is an error and
`Int.debugString(3)` is `"3"`. See [calling a method through its
type](~gcsl2/language/traits-and-methods#calling-a-method-through-its-type).

A type parameter of a
[generic function](~gcsl2/language/functions) isn't a value: the types a
call gives it aren't kept while the program runs.

## One name, one meaning

Types and values share one set of names, so a name means a type or a
value, never both. A later `let` can shadow a type's name, as it can any
name. A type declared in a block that gives an object is a field of the
object, unless it is declared with `let type`, so declaring a field of the
same name is an error. See
[Declaring Types](~gcsl2/language/declaring-types).

A function can be attached to a type by declaring it beside the type, with
the same name. Calling the type's name calls the function, which is how a
type can have a constructor that checks or fills in its value:

```gcsl
let type Version = distinct String
fn Version(text: String): Version {
    Version{ if text == "" { "0" } else { text } }
}
[Version(""), Version("1.3"), Version{ "raw" }]    # [Version{ "0" }, Version{ "1.3" }, Version{ "raw" }]
```

`Version{ … }` still makes a value directly, unless the type is
[sealed](~gcsl2/language/declaring-types). A type with no function
attached can't be called, so `Int(3)` is an error.

"Beside the type" means in the same block, or, in a
[module](~gcsl2/language/modules), in the same directory, in any of its
files. A function of the type's name declared in another directory is an
ordinary function, which hides the type there, and is reported with a
warning.

## The types of types

| Type | Values |
|---|---|
| `Type` | Every type |
| `Type<X>` | Every type that fits inside `X`, such as `X` itself, a member of the enum `X`, or a literal type of `X` |

The value `Int` is a `Type<Int>`, and also a `Type<Int | String>` and a
`Type`. A function that takes a `Type<Toolchain>` can be given
`Toolchain::C` or any other member, and a type parameter can take its type
from a type given as a value:

```gcsl
type Toolchain = enum
type Toolchain::C = { root: String }
fn kind(of: Type<Toolchain>): String {
    if of == Toolchain::C { "c" } else { "other" }
}
kind(Toolchain::C)    # "c"
```

An integer such as `3` can be converted to a `Float`. The type `Int`
itself can't be given where a `Type<Float>` is expected. A test such as
`x is t` leaves `x` unchanged, so if `t` is a `Type<Float>`, every value
it recognizes must already be a float.

## `typeof`

`typeof e` is the type of the expression `e`, as a value. It can also be
written where a type is expected, and then means that type:

```gcsl
let config = { jobs = 4 }
let copy: typeof config = { jobs = 4; extra = true }
[typeof config, copy]    # [{ jobs: 4 }, { jobs = 4 }]
```

GCSL 2 checks the operand of `typeof` without running it. For example,
the declaration below uses the result type of `fail`. It gives `x` the
type `Int` without making the call or throwing an error.

```gcsl
fn fail() -> Int { throw "oops" }
let x: typeof fail() = 1
x    # 1
```

When each call determines a lambda's parameter types, you can still use
`typeof` for a local annotation. GCSL 2 cannot keep that type as a value
while the program runs, even if you give it an alias.

```gcsl
let id = n => n
let copy: typeof id = id
copy(2)    # 2
```

A binding whose value is a type known before the program runs can be
written where a type is expected too: after `let T = Int`, `let x: T = 3`
declares an `Int`.

## Testing against a type held in a binding

`x is t`, where `t` is a binding that holds a type, tests `x` against
whichever type `t` holds while the program runs. If `t` is a `Type<X>`,
`x` is narrowed to `X` where the test is true:

```gcsl
fn twice(value: Any, ty: Type<Int>): Int {
    if value is ty { value * 2 } else { 0 }
}
[twice(4, Int), twice("a", Int), twice(4, type 4)]    # [8, 0, 8]
```

A test against a type in a binding can look at the items of a list, which
computes them, so `[1, "x"] is t` with `t` holding `List<Int>` is `false`.
If the checker can see that a test would have to tell two callables apart
by their parameter or result types, it reports an error.
See [Types](~gcsl2/language/types) for what tests can tell.

This limit also applies to a callable in a list, a tuple or an object.
For example, a test on an `Any` value can tell whether a field holds a
callable that takes one argument, using `(Never): Any`. It cannot tell
whether the callable takes an `Int` and gives a `String`. A field holding a
*type* can still be tested against `Type<(Int): String>`, because a type
value includes the signature.

A generic test may first encounter a callable type when the function runs.
In that case, the test checks the signature the callable has kept, without
calling it. If that signature cannot establish the requested types, the
test gives `false`. For example, a generic function can share one body
between calls and lose the types of a particular use.

```gcsl
fn accepts<T>(value: Any, ty: Type<T>): Bool { value is ty }
fn increment(n: Int): Int { n + 1 }
type Step = (Int): Int
[accepts(increment, Step), accepts(increment, type (String): Int)]    # [true, false]
```

A [trait](~gcsl2/language/traits-and-methods) used as a type value keeps
its type arguments. For example, a range gives integers, so it passes a
test against `Iterable<Int>` and fails one against `Iterable<String>`.

```gcsl
fn holds(value: Any, ty: Type): Bool { value is ty }
[holds(1..3, Iterable<Int>), holds(1..3, Iterable<String>)]    # [true, false]
```

## Comparing types

`==` compares two types by the values they hold. An alias is equal to the
type it names, a distinct type is not equal to its payload's type, and the
order of a union's members doesn't matter:

```gcsl
let type Size = { width: Int }
let type Version = distinct String
[Size == type { width: Int }, Version == String, Int | String == String | Int, Int == type 1 | Int]    # [true, false, true, true]
```

A type can't be a key of an object.
