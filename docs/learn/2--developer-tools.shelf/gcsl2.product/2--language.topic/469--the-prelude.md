---
title: The Prelude
type: reference
description: What every GCSL 2 file sees without importing it, the traits
  ToString and Debug, the enum Error, the type Object, the traits behind
  the language's operators, comparisons and loops, and print, eprint and
  debug; which
  values implement each trait; the prelude as a module that imports; and
  how a file's own names hide the prelude's.
related:
  - gcsl2/language/traits-and-methods
  - gcsl2/language/strings
---

The prelude is GCSL 2 code that every file sees, in a scope around the
file's own. It holds the traits the language uses for its own behavior, so
that a type you declare can take part in that behavior the way a built-in
type does. It also holds `Error`, what a failure throws. The prelude holds
declarations only: nothing in it is checked or run unless a program uses
it.

## ToString

`ToString` describes a value that can be shown as plain text, with one
method:

```gcsl
type ToString = trait {
    fn toString(): String
}
```

Strings, numbers, and booleans implement it. A value can be
[interpolated](~gcsl2/language/strings#interpolation) into a string if its
type implements `ToString`, so a type of your own can be interpolated once
you write an `impl` for it:

```gcsl
type Point = { x: Int; y: Int }

impl ToString for Point {
    fn toString(): String { "({this.x}, {this.y})" }
}

let corner: Point = { x = 3; y = 4 }
"the corner is at {corner}"    # "the corner is at (3, 4)"
```

A distinct type of a string, a number, or a boolean implements `ToString`
through its payload's type, and is shown as its payload. An `impl` for the
distinct type itself is more specific, and wins.

`print` and `eprint` show a value by its type's own `ToString`, and any
other value by its [debug form](#debug). A `ToString` a distinct type has
only through its payload doesn't count, so a distinct type over `Int` is
printed in its debug form, or by its own `Debug` if it has one:

```gcsl
type Money = distinct Int
impl Debug for Money { fn debugString(): String { "${this}" } }

print(Money{ 3 })    # writes $3
"{Money{ 3 }}"       # "3"
```

Objects and lists don't implement `ToString`, since there's no one plain
form for them. Show one with `debugString()`.

## Debug

`Debug` describes the debug form every value has, which `gcsl2 run` prints:

```gcsl
type Debug = trait {
    fn debugString(): String
}
```

The language gives every value its debug form, with a
[default impl](~gcsl2/language/traits-and-methods#default-impls) of `Debug`
for `Any`. A string's debug form is in quotes, and an object's lists its
fields:

```gcsl
[{ name = "zlib"; jobs = 4 }.debugString(), "zlib".debugString()]    # ["{{ name = \"zlib\"; jobs = 4 }}", "\"zlib\""]
```

The result is a string, which is shown here in its own debug form, so its
quotes and braces are escaped.

A distinct type or an enum's member can give its own debug form with an
`impl` of `Debug`, which wins over the default:

```gcsl
type Version = distinct String
impl Debug for Version { fn debugString(): String { "v{this}" } }

Version{ "1.3" }.debugString()    # "v1.3"
```

A type's own form applies inside lists and objects too. You see it in
`debugString()`, in output from `print`, in assertion reports, and in the
result of `gcsl2 run`. The command computes the whole result before it
calls your debug methods. If a method fails, the command reports the
failure instead of printing the result.

```gcsl
type Version = distinct String
impl Debug for Version { fn debugString(): String { "v{this}" } }

[Version{ "1.3" }, 2]    # [v1.3, 2]
```

An `impl` of `Debug` for any other type is an error: a value's debug form
is chosen by the type it carries while the program runs, and only a
distinct type's values and an enum's members carry one.

## The language's behaviors

The other traits in the prelude are the language's behaviors: an operator,
a comparison, `in`, `[…]`, or `for` goes through one of them for a value
whose type implements it. The language's own types implement those they
take part in, so a [bound](~gcsl2/language/traits-and-methods#a-trait-as-a-type)
such as `T: Add<T, T>` takes an `Int`.

| Trait | Its method | What it backs |
|---|---|---|
| `Equatable` | `equalBy(): Any` | `==` and `!=`, for a distinct type or an enum's member |
| `Comparable` | `compare(other: This): Int` | `<`, `<=`, `>`, `>=` |
| `Add<Other, Result>` | `add(other: Other): Result` | `+` |
| `Subtract<Other, Result>` | `subtract(other: Other): Result` | `-` between two values |
| `Multiply<Other, Result>` | `multiply(other: Other): Result` | `*` |
| `Divide<Other, Result>` | `divide(other: Other): Result` | `/` |
| `FloorDivide<Other, Result>` | `floorDivide(other: Other): Result` | `//` |
| `Remainder<Other, Result>` | `remainder(other: Other): Result` | `%` |
| `Power<Other, Result>` | `power(other: Other): Result` | `**` |
| `And<Other, Result>` | `both(other: Other): Result` | `and`, for a type other than `Bool` |
| `Or<Other, Result>` | `either(other: Other): Result` | `or`, for a type other than `Bool` |
| `Negate<Result>` | `negate(): Result` | `-` before a value |
| `Not<Result>` | `invert(): Result` | `not`, for a type other than `Bool` |
| `Contains<Item>` | `contains(item: Item): Bool` | `in` and `not in` |
| `Index<Key, Value>` | `at(key: Key): Value` | `x[key]` and slices |
| `Iterable<Item>` | `iterate(): Iterator<Item>` | `for`, and `...` in a list |
| `Iterator<Item>` | `next(): [Item, Iterator<Item>]?` | A computed sequence: the next item and the rest |
| `Stream<Item>` | `next() -> Item?` | `for` over something pulled from in order |

The language's own rules for numbers, strings, and booleans come first:
`1 + 2` never calls `add`. Every iterator is iterable, giving itself, and
every iterable implements `Contains`, by default `impl`s. Lists, ranges,
and strings are iterators. `Iterable` has default methods, such as `map`,
`isAny` and `sort`, which every iterable has, a type of your own with an
`impl` of it included: see
[Iterable Methods](~gcsl2/language/iterable-methods). See
[Traits and methods](~gcsl2/language/traits-and-methods#the-language-s-behaviors)
for implementing them.

## Error

`Error` is what a failure throws: an implicit enum whose bound is a trait
with a default method, so every member has a message without an `impl`:

```gcsl
type Error = enum implicit trait {
    fn message(): String { this.debugString() }
}
```

The prelude declares a member for each of the language's own failures,
such as `Error::IndexOutOfRange`, with an `impl` that gives it a better
message, and `Error::Message`, which `throw "text"` throws. See
[Errors](~gcsl2/language/errors).

## Object

`Object` is `{ [Any]: Any }`, the type of every object. A method written
for every object is reached through it when a field of the same name hides
it, as in `Object.describe(package)`. See
[Objects](~gcsl2/language/objects#methods-and-fields).

The prelude's file `objects.gcsl` gives every object its methods, such as
`keys`, `get` and `merge`, and every iterable `group`, `keyed` and
`toObject`. See [the methods of every
object](~gcsl2/language/objects#the-methods-of-every-object).

## The prelude is a module

The prelude is an ordinary module of GCSL 2 files, which can import like
any other. Its names are in scope in every file without an import, and a
tool offers them as it offers any name in scope.

- The language's own file holds the traits, `Error`, and the methods of
  the built-in types.
- `print.gcsl` holds `print` and `eprint`. It imports the standard module
  `io`, whose `stdout` and `stderr` they write to.
- `debug.gcsl` holds `debug`.
- `bytes.gcsl` holds [`Bytes`](~gcsl2/language/bytes), its methods, and
  the methods of `String` that make and hash bytes.
- `iterable.gcsl` holds the methods of every iterable beyond those of
  `Iterable` itself, and more methods of lists and ranges.
- `objects.gcsl` holds the methods of every object.

A program loads `print.gcsl` and `debug.gcsl` only if it can use a name
they declare, so a program that never prints never loads `io`. A file
that implements a public trait, as `bytes.gcsl` implements `Comparable`
for `Bytes`, is always loaded, since the trait means every `impl` of it.
`iterable.gcsl` and `objects.gcsl` implement none, so a program loads each
only if it writes the name of one of its methods after a dot, declares a
method or a static member of the same name, or writes a name after a dot
close enough to one to be offered as a likely typo. A program means the
same either way. A tool loads all of them, so that it can offer every
name.

A failure inside one of them, shown with the full library trace, names
the file, as in `<prelude/print.gcsl>:4:10`.

A host's own prelude, which files of its extension see, is a module in the
same way: it can import a standard module.

## Hiding a prelude name

A name a file declares hides the prelude's, as a name declared in a block
hides one from around it. The prelude's own behavior is unaffected:
interpolation still goes through the prelude's `ToString`, whatever a file
names `ToString`.

```gcsl
type ToString = Int
let count: ToString = 3
"{count}"    # "3"
```
