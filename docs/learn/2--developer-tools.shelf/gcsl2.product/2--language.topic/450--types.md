---
title: Types
type: concept
description: How GCSL 2 types values as sets, how to write a type, what
  none, unions, optional values, object types, types for other fields, and
  literal types are, why an inferred type never constrains, how objects lose
  extra fields, and how is, ==, and match narrow a value's type.
related:
  - gcsl2/language/if-and-match
  - gcsl2/language/bindings
  - gcsl2/language/declaring-types
  - gcsl2/language/types-as-values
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
| `Bytes` | Binary data: runs of bytes. See [Bytes](~gcsl2/language/bytes). |
| `None` | The single value `none` |
| `List<T>` | Lists of `T`. See [Lists and Ranges](~gcsl2/language/lists-and-ranges). |
| `[A, B]` | Lists of two items, the first an `A` and the second a `B` |
| A range | Ranges of integers, such as `0..10` |
| `{ a: Int; b: Bool }` | Objects with at least those fields. See [Object types](#object-types). |
| `{ [String]: Int }` | Objects whose fields have string keys and `Int` values. See [Object types](#object-types). |
| `(Int): Int` | Unordered functions of an `Int` giving an `Int`. See [Functions](~gcsl2/language/functions). |
| `(Int) -> Int` | Functions of an `Int` giving an `Int` that can be ordered |
| `(Int): Int throws Error::Parse` | Unordered functions of an `Int` giving an `Int` that can throw `Error::Parse` and nothing else. See [Errors](~gcsl2/language/errors#callable-types). |
| `Thunk<Int>` | Unordered callables that take no arguments and give an `Int`: `(): Int`. An argument given to a parameter of this type is wrapped, not computed. See [Thunk parameters](~gcsl2/language/functions#thunk-parameters). |
| `A \| B` | The values of `A` and those of `B`. See [Unions](#unions). |
| `T?` | `T` or `none`. See [Optional values](#optional-values). |
| `Any` | Every value |
| `Never` | No values: the type of `throw`, `return`, `break`, and `continue` |
| `Type`, `Type<T>` | Types, or the types that fit inside `T`. See [Types as Values](~gcsl2/language/types-as-values). |

A literal, such as `"debug"` or `3`, is a type too. See
[Literal types](#literal-types). A type can be given a name, and a
distinct type or an enum makes values of its own; see
[Declaring Types](~gcsl2/language/declaring-types) and
[Enums](~gcsl2/language/enums).

## Writing a type

A binding's type can be written after its name, and the binding then
holds only values of that type:

```gcsl
let modes: List<"debug" | "release"> = ["debug"]
let size: { width: Int; height: Int } = { width = 3; height = 4 }
let port: Int? = none
```

A written type is kept exactly as it is written, and diagnostics show it
that way.

`Any` holds every value, but allows nothing to be done with one except
holding it and passing it on. To use the value, first find out what it is
with `is`, which narrows it:

```gcsl
let setting: Any = 8080
let port = if setting is Int { setting } else { 80 }
port    # 8080
```

`Never` holds no values. It is the type of an expression that never gives
one, such as `break`.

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

The unions the checker works out are kept simple: `1 | Int` is `Int`, and
`true | false` is `Bool`. A union that is written is kept as written, so
`"debug" | String` still says `"debug"`.

A field that every member of a union of objects has can be read. Its type
is the union of the members' types for it:

```gcsl
let mirrored = false
let source = if mirrored { { kind = "git"; url = "https://example.com/a.git" } } else { { kind = "tarball"; path = "a.tar" } }
source.kind    # "tarball", of the type "git" | "tarball"
```

A field that only some members have can't be read until the value is
narrowed to them; see [Narrowing](#narrowing).

## Optional values

`T?` is short for `T | None`: a value that might be missing. Two operators
work with one:

- `a?.b` reads the field `b` of `a`, unless `a` is `none`, in which case it
  gives `none`.
- `a ?? b` gives `a`, unless `a` is `none`, in which case it gives `b`. `b`
  is computed only then.

```gcsl
let config = if true { { port = 8080 } } else { none }
let port = config?.port ?? 80
port    # 8080
```

Reading a field with `.` from a value that might be `none` is an error.
`??` groups to the right, so `a ?? b ?? c` tries each in turn, and binds
more tightly than a comparison, so `x ?? 0 == 0` compares `x ?? 0`.

Comparing with `none` narrows a value too: inside `if x != none { … }`,
`x` isn't `none`.

## Object types

An object type lists fields and their types: `{ width: Int; height: Int
}`. Object types are structural: any object with those fields has the
type, however it was made. They are also open: an object with more fields
fits, and the order of the fields doesn't matter.

An object given a type with fewer fields loses the others, and becomes
exactly that type:

```gcsl
let size: { width: Int; height: Int } = { width = 3; height = 4; depth = 5 }
size    # { width = 3; height = 4 }
```

So a value always has exactly the fields its type says. Losing a field
computes nothing: the new object shares the original's values. Fields of
objects inside lists and other objects are dropped too, and an integer
becomes a float wherever a `Float` is expected:

```gcsl
let points: List<{ x: Float }> = [{ x = 1; label = "a" }, { x = 2.5 }]
points    # [{ x = 1.0 }, { x = 2.5 }]
```

An object given a union of object types takes the fields of the matching
member with the most required fields. When a field's type rules out a
member, passing the object to a function keeps that choice. Here the tag
rules out `Ratio`, so the count stays an integer.

```gcsl
type Ratio = { tag: "ratio"; n: Float; label?: String }
type Count = { tag: "count"; n: Int; label?: String }
fn amount(x: Ratio | Count) { x.n }
amount({ tag = "count"; n = 2 })    # 2
```

### Optional fields

A field written `name?: Type` might be missing. An object fits whether or
not it has the field, and reading it gives an optional value:

```gcsl
type Server = { name: String; port?: Int }
let plain: Server = { name = "a" }
let tuned: Server = { name = "b"; port = 8080 }
[plain.port ?? 80, tuned.port ?? 80]    # [80, 8080]
```

A field with a key that isn't a name is written the same way, as in
`[443]?: String`. The checker shows the fields it knows might be missing
this way too: a spread of a union of objects, `filter`, `pick` given a key
not known while checking, and `group` make them.

### Types for other fields

An object type can give a type to the fields it doesn't list: a key type
in brackets, then `:`, then the type of those fields' values. An object
given the type keeps every field whose key is in the key type, so it can
hold fields whose keys are worked out while the program runs:

```gcsl
let mut squares: { [Int]: Int } = {}
for i in 1..4 { squares := { ...squares; [i] = i * i } }
[squares, squares[3], squares.get(9)]    # [{ [1] = 1; [2] = 4; [3] = 9 }, 9, none]
```

A field the type doesn't list might be missing. Reading one with `[…]`
throws `Error::KeyNotFound` if it is, as reading past the end of a list
does; `get` gives `none` instead, and so does a read with a dot. A field
the type does list is read as usual:

```gcsl
let scores: { best: Int; [String]: Int } = { best = 3; zlib = 1 }
[scores.best, scores.zlib ?? 0, scores.curl ?? 0]    # [3, 1, 0]
```

A key type made only of literals lists exactly those keys, and an object
given it must have each one: `{ ["debug" | "release"]: List<String> }`
needs a `debug` field and a `release` field, and reads them as usual. See
[Objects](~gcsl2/language/objects#keys) for keys that aren't names.

A value can't be tested with `is` against a type for other fields: the
test would have to compute every field. Test against the fields a type
lists, then read the others.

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

A list literal's items keep their literal types too: `["a", "b"]` has the
type `["a", "b"]`, which fits `List<"a" | "b">` and `List<String>`. See
[Lists and Ranges](~gcsl2/language/lists-and-ranges).

Literal types widen to the type they belong to where a value stands for
values that change: after a loop, a binding the loop changes has its type
widened, as [Bindings](~gcsl2/language/bindings) explains. So does a list
built up in a loop.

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
`false`, or `none`, on either side of the comparison.

`x` can also be a field of a name, as in `source.kind`, or a field of a
field. Then the name is narrowed, to the members of its union whose field
can be the value:

```gcsl
let source = if false { { kind = "git"; url = "https://example.com/a.git" } } else { { kind = "tarball"; path = "a.tar" } }
let place = if source.kind == "git" { source.url } else { source.path }
place    # "a.tar"
```

`not` swaps what a condition tells. In `a and b`, what `a` tells when true
holds while `b` is checked, and in `a or b`, what `a` tells when false
does:

```gcsl
let found = if true { 3 } else { none }
found is Int and found > 2    # true
```

The arms of a `match` narrow the matched name the same way. After an `if`
whose branch always leaves a loop, what the other branch was told holds
for the rest of the block.

A value of a distinct type narrowed to a built-in type is converted to it,
as passing it to a parameter of that type converts it: it loses its mark,
and has the built-in type's methods. Narrowed to its own type, a union
that names it, or a trait, it keeps its mark and its own methods:

```gcsl
type Version = distinct String
impl ToString for Version { fn toString(): String { "v{(this: String)}" } }

let value: Any = Version{ "1.2" }
[
    if value is String { value.toString() } else { "" },
    if value is Version { value.toString() } else { "" },
]    # ["1.2", "v1.2"]
```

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

`x is T` tests whether `x`'s value is in the type `T`, which can be any
type:

```gcsl
let found = if true { 3 } else { none }
found is Int | String    # true
```

A test looks at the value alone: `1 is Float` is `false`, though `1` can be
used where a `Float` is expected. The type can also be held in a binding,
and the test then uses whichever type the binding holds; see
[Types as Values](~gcsl2/language/types-as-values).

A test against an object type checks each listed field, including fields
with keys such as `[1]`. The object must have the field and its value must
be in the field's type.

```gcsl
{ [1] = 7 } is { [1]: Int }     # true
{ [1] = "7" } is { [1]: Int }   # false
{} is { [1]: Int }              # false
```

A test against a tuple type looks at the list's length and items. Both
tests compute only the fields and items needed to decide the answer.

The types of a list's items can't be tested: the list would have to be
computed in full. A test that only they could decide, such as telling a
`List<Int>` from a `List<String>`, is an error.

The same rule applies to a list inside a tuple or an object. For example,
if `x` has type `Any`, testing it against `{ items: List<String> }` would
require checking every item. Test against `{ items: List<Any> }` first,
then check the items you use. A different tuple length or a field such as
`tag` with a different literal value can rule out an alternative on its own.

A test against a callable type looks at how the callable is called: how
many parameters it has, which have defaults, which one collects the rest,
which take a callable it can store, and whether it is ordered. It can't
look at the types of the parameters or of the result. So a test can tell
`(Int): Int` from `(Int, Int): Int`, but not from `(String): Int`, which
is an error:

```gcsl
fn pick(two: Bool) { if two { (a: Int, b: Int) => a + b } else { (n: Int) => n } }
let f = pick(false)
if f is (Int): Int { f(5) } else { f(1, 2) }    # 5
```

A value of type `Any` can be any callable, so a test against a callable
type is decided only if every callable called that way is in the type:
each parameter takes `Never`, and the result is `Any`. So
`x is (Never): Any` tells whether `x` is an unordered function of one
parameter, and `x is (Never) -> Any` whether it is any function of one
parameter. A
value that passes can be held and passed on, but not called, since no
argument fits `Never`. A test such as `x is (Int): Int` on `Any` is an
error: give the value its callable type where it is made instead.
