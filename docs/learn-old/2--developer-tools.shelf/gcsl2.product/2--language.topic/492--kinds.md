---
title: Kinds
type: concept
description: How a GCSL 2 kind, declared with defkind, gives definitions
  such as tests and builds a name of their own and a body it decides how
  to run.
related:
  - gcsl2/language/functions
  - gcsl2/language/properties
  - gcsl2/language/imports-and-exports
---

A function is one kind of definition. A program can declare others, such
as a test or a build, with `defkind`. A definition of a kind is written
with the kind's name in place of `fn`, and the kind decides what to do
with its body: run it, run it more than once, or keep it for a host to
run later.

```gcsl
defkind test<R>(name: String, body: () -> R) -> R {
    print("running {name}")
    body()
}

test boots() { vm.boot() }

test@boots()    # prints "running boots", then boots the VM
```

## Declaring a kind

A kind is a function. It takes exactly two parameters: the definition's
name, a `String`, and its body, a callable that takes no arguments. It
can be called directly, like any function:

```gcsl
test("manual", () => 1 + 1)    # 2
```

A kind usually has a type parameter for what a body gives, as `R` above,
and gives back what it likes. A kind can keep the bodies it is given:
its body parameter is always `escaping`, whether or not that is written.

```gcsl
defkind later<R>(name: String, body: Thunk<R>): List<Thunk<R>> { [body] }
```

Anything else a definition tells its kind is said with
[properties](~gcsl2/language/properties), as `#[timeout(30)] test
boots() { … }`, not with more parameters.

## Defining something of a kind

A definition of a kind is written like a function, with the kind's name
first:

```gcsl
test boots() { vm.boot() }
test sums(n: Int): Int { n + 1 }
let test helper() { 1 }
test dev.peios.installerd() { "x" }
```

It can be used anywhere in its block, as a function can, and its kind can
be declared before or after it. A definition of a kind can't have type
parameters of its own: what it gives decides its kind's.

Each kind has names of its own. A definition is named by its kind and its
name, joined by `@`: `test@boots`, `test@dev.peios.installerd`. So
`test@boots` and a function `boots` can both be declared. A name can't
hold `@`, even in backticks, so `test@boots` always means the definition
`boots` of the kind `test`.

## Definitions held by an object

A block's object holds the definitions of kinds the block declares, even
a block that declares nothing else, and they are read from it with a dot:

```gcsl
let suite = { size = 2; test boots() { size + 1 } }
suite.test@boots()    # 3
```

They are not its fields. `keys()`, `values()`, `entries()`, `len()`,
`for k, v`, `in`, `==`, the debug form and the other object methods don't
see them, and a written object type, such as `Object`, can't name one:

```gcsl
suite              # { size = 2 }
suite.keys()       # ["size"]
suite == { size = 2 }    # true
```

A definition declared with `let` is private to its block, and the object
doesn't hold it.

A spread copies an object's definitions with its fields, and a
definition reads the fields of the object it is read from, as a function
in an object does. A later declaration or spread replaces a definition
with the same name:

```gcsl
let copy = { ...suite; size = 10 }
copy.test@boots()      # 11
let other = { ...suite; test boots() { 0 } }
other.test@boots()     # 0
```

`merge` and `mergeDeep` work on fields, so the object they give doesn't
hold the receiver's definitions.

`fn` is the plain kind, whose definitions are named without it: `fn@boots`
is an error, with a fix to `boots`.

## Using a definition of a kind

`test@boots` is a function, which can be called, kept and passed on like
any other. Calling it calls the kind with the definition's name and its
body, and gives what the kind gives:

```gcsl
defkind twice<R>(name: String, body: Thunk<R>): List<R> { [body(), body()] }

twice dice(sides: Int) { sides * 2 }

twice@dice(6)    # [12, 12]
let roll = twice@dice
roll(3)          # [6, 6]
```

The body the kind is given has the call's arguments already in it: it is
a thunk, called with `()`. The kind can't see the arguments, and decides
whether to run the body, when, and how often:

```gcsl
defkind later<R>(name: String, body: Thunk<R>): Thunk<R> { body }

later answer(n: Int) { n + 1 }

let kept = later@answer(41)
kept()    # 42
```

A `return` in a definition's body leaves the body, and gives the kind what
it returns. A failure in the body happens where the kind calls it, so a
kind can catch it.

## Ordered and unordered definitions

A kind's body parameter says whether its definitions are ordered. Its
type is both their default and their limit:

- With `body: () -> R`, a definition is ordered unless it is written with
  `:`. `test boots() { print("hi") }` needs no `->`.
- With `body: Thunk<R>`, which means `(): R`, a definition is unordered,
  and writing it with `->` is an error that names the kind.

```gcsl
defkind build<R>(name: String, body: Thunk<R>): R { body() }

build app() { compile() }      # unordered
build other() -> { print(1) }  # error: a definition of `build` cannot be ordered
```

A definition's body must give what its kind's body parameter gives. With
`body: Thunk<List<File>>`, a definition that gives a `String` is an error
at the definition.

## Kinds keyed on an enum

A kind can be keyed on an enum, so that each member of the enum has
definitions of its own. The kind is declared beside the enum, in the
enum's directory, with the enum's name. It takes the member between the
name and the body, as `Type<T>`, where `T` is its first type parameter,
bounded by the enum:

```gcsl
type Toolchain = enum { [String]: String }
type Toolchain::C = { cc: String }
type Toolchain::Rust = { rustc: String }

type Def<T> = { version: Int; tool: T }

type Built = { name: String; member: Type<Toolchain>; version: Int }

defkind Toolchain<T: Toolchain>(name: String, member: Type<T>, body: Thunk<Def<T>>): Built {
    { name = name; member = member; version = body().version }
}

Toolchain::C gcc() { { version = 13; tool = Toolchain::C{ cc = "gcc" } } }
Toolchain::Rust stable() { { version = 1; tool = Toolchain::Rust{ rustc = "rustc" } } }

Toolchain::C@gcc()       # { name = "gcc"; member = Toolchain::C; version = 13 }
Toolchain::Rust@stable() # { name = "stable"; member = Toolchain::Rust; version = 1 }
```

A definition names the member in its head, and the member is the kind's
`T`, so each body is checked for its own member: `Toolchain::C gcc()`
must give a `Def<Toolchain::C>`. Each member's definitions are its own,
so `Toolchain::C@gcc` and `Toolchain::Rust@gcc` can both be declared. A
member declared in another directory, where the enum is imported, has
definitions there too.

The kind is attached to the enum as a function of a type's name is:
calling `Toolchain(…)` calls the kind. A definition written with the
enum's name alone, `Toolchain gcc()`, is an error: it names a member.

## Kinds across directories

A kind is imported as any name is, and keeps its name: `import test from
lib` lets a file define tests, and `import test as check from lib` is an
error. A definition of a kind is imported by its kinded name, `import
test@boots from lib` or `import Toolchain::C@gcc from lib`, which can't
be renamed either.

A directory's object holds the definitions its files declare, so they
can also be read through the directory, as in `lib.test@boots()`, or
copied into an object with `{ ...lib }`. A directory that exports a
definition of a kind holds it too, so `util.test@boots()` and, with `let
u = util`, `u.test@boots()` both read one that `util` exports. It still
reads the fields of the directory that declares it, even in a copy of
`util`'s object.

See [Functions](~gcsl2/language/functions) for `Thunk` parameters and
`escaping`.
