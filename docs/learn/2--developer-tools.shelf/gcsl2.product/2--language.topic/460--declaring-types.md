---
title: Declaring Types
type: concept
description: How GCSL 2's type declarations name types, take types as
  parameters, and refer to themselves, how a distinct type makes values of
  its own, and how an ascription gives an expression a type.
related:
  - gcsl2/language/types
  - gcsl2/language/enums
  - gcsl2/language/types-as-values
---

A type declaration gives a type a name. The name can then be used wherever
a type can be written, and diagnostics show it as it is written:

```gcsl
type Size = { width: Int; height: Int }
let size: Size = { width = 3; height = 4; depth = 5 }
size    # { width = 3; height = 4 }
```

A declaration can also make an [enum](~gcsl2/language/enums), a family of
distinct types, or a [trait](~gcsl2/language/traits-and-methods), which
describes behavior that types share.

## Aliases

A declaration such as `type Size = …` makes an alias: `Size` is the type it
names, and an object given it loses the fields it doesn't list, as it would
given `{ width: Int; height: Int }`. See [Types](~gcsl2/language/types).

A type's name can be used anywhere in the block that declares it, including
before the declaration, so types can be declared in whatever order reads
best:

```gcsl
let modes: List<Mode> = ["debug"]
type Mode = "debug" | "release"
modes    # ["debug"]
```

A type declared in a block that gives an object is a field of the object,
since a type is a value; see [Types as Values](~gcsl2/language/types-as-values).
Declare it with `let type` to keep it local to the block, as `let` does for
a value:

```gcsl
let type Port = Int
http: Port = 80
```

The value of this file is `{ http = 80 }`. Without the `let`, it would be
`{ Port = Port; http = 80 }`.

## Types that take types

A declaration can take types as parameters, written in angle brackets after
its name. Each use gives it those types:

```gcsl
type Pair<A, B> = { first: A; second: B }
let pair: Pair<Int, String> = { first = 1; second = "a" }
pair.second    # "a"
```

A parameter can have a bound, written after a `:`. Each type given for it
must fit inside the bound, and a bound can refer to the parameters before
it:

```gcsl
type Setting<T, Initial: T> = { value: T; initial: Initial }
let jobs: Setting<Int, 1> = { value = 8; initial = 1 }
jobs.value - jobs.initial    # 7
```

A bound can mention its own parameter inside a trait or a structure.
For example, `T: Add<T, T>` requires addition on two values of `T` to
give a `T`, and `T: { next: T? }` requires a field called `next`.

GCSL 2 rejects `T: T` and `T: U, U: T`. Following those bounds would
lead straight back to the same parameter. An alias or a union can
introduce the same problem. For example, `T: T?` expands to `T: T | None`.

A declaration that takes types can only be used with them: `Pair` alone is
an error.

A nonrecursive alias can take another use of itself as an argument. With
`type Maybe<T> = T | None`, a declaration such as
`type Result = Maybe<Maybe<Int>>` still describes an integer or `none`.

## Types that refer to themselves

A type can refer to itself, directly or through other declarations, as
long as each reference is inside a structure such as an object or a list:

```gcsl
type Tree = { value: Int; children: List<Tree> }
fn total(tree: Tree): Int {
    let mut sum = tree.value
    for child in tree.children { sum += total(child) }
    sum
}
total({ value = 1; children = [{ value = 2; children = [] }] })    # 3
```

A field that can be `none` ends a chain, as in `type Node = { name: String;
next: Node? }`. A declaration that is only itself, such as
`type A = A | Int`, has no meaning, and is an error.

A type that takes types must refer to itself with the same arguments, as
`type Tree<X> = { value: X; children: List<Tree<X>> }` does. In
`type T<X> = { next: T<List<X>>? }`, each step into `next` would be a new
type, `T<List<X>>`, then `T<List<List<X>>>`, without end, so the declaration
is an error. This holds through other declarations too. An argument can
also be a type that holds none of the parameters, such as `Int`.

A value tested against a type that refers to itself is tested as deep as it
goes, and a value given one loses the fields it doesn't list at every
depth.

## Distinct types

A distinct type has the same values as another type, its payload, but is a
type of its own. Declare one with `distinct`, and make a value of it by
writing the type's name and then the payload in braces:

```gcsl
let type Version = distinct String
let type Rectangle = distinct { width: Int; height: Int }
let release = Version{ "1.3" }
let window = Rectangle{ width = 3; height = 4 }
[release, window.width * window.height]    # [Version{ "1.3" }, 12]
```

When an object is the payload, its fields go in the braces, as they do in a
block. A value shows its type when it is shown, as `Version{ "1.3" }` does.

A value of a distinct type fits wherever its payload's type does, and
operations treat it as its payload: `release + ".1"` is a string, and
`window.width` reads the payload's field. A value of the payload's type
doesn't fit the distinct type, so a plain string can't be passed where a
`Version` is needed:

```text
error: `v` is declared as `Version`, but its value is a `String`
  ╭▸ input.gcsl:2:18
  │
2 │ let v: Version = "1.3"
  │        ┬──────   ━━━━━
  │        │
  ╰╴       declared as `Version` here
```

`is` tells a distinct value from a plain one, so `Version{ "1.3" } is
Version` is `true` and `"1.3" is Version` is `false`. A distinct value is
still in its payload's type: `Version{ "1.3" } is String` is `true`.

`==` compares two values of one distinct type by their payloads. Comparing
a distinct value with a plain one is an error, because they are never
equal.

A value given its payload's type becomes a plain value of that type, as an
object given a type with fewer fields loses the others. So a value and its
type always agree:

```gcsl
let type Version = distinct String
fn plain(text: String): Bool { text is Version }
let held: String = Version{ "1.3" }
[plain(Version{ "1.3" }), held]    # [false, "1.3"]
```

A function that takes a `String` treats what it is given as a string, with
a string's methods. A trait keeps a value as it is, and so does a type
parameter, `Any`, the distinct type itself and, for an enum's member, its
enum: `fn show(x: ToString)` given a `Version` gets the `Version`, and
calls its own `toString`. A spread copies the payload's fields, so `{
...window; depth = 1 }` is a plain object.

A distinct type's payload can itself be a distinct type, and its values
then carry both: `Stable{ Version{ "2" } }` is a `Stable` and a `Version`.

A union that names the distinct type keeps its values, even when the
payload could convert to another member. Here only the plain integer
becomes a float.

```gcsl
type Count = distinct Int
fn read(x: Count | Float): Any { x }
[read(Count{ 3 }), read(3)]    # [Count{ 3 }, 3.0]
```

## Sealed types

`sealed` limits making a value of a distinct type, or of an enum's member,
with `Type{ … }` to the directory the type is declared in, or to its file
if it is in no [module](~gcsl2/language/modules). Pair it with a function
of the type's name, which is where a value is checked before it is made:

```gcsl
type Version = sealed distinct String

fn Version(text: String): Version {
    assert text != "", "a version cannot be empty"
    Version{ text }
}
```

Code in another directory that imports this one as `types` makes a
version by calling `types.Version("1.3")`. Making one directly is an
error:

```text
error: `types.Version` is sealed, so only its own directory can make one with `types.Version{ … }`
  ╭▸ bad/a.gcsl:2:1
  │
2 │ types.Version{ "1.3" }
  │ ━━━━━━━━━━━━━
  │
  ╰ help: call `types.Version(…)`, which its directory declares to make one
```

A sealed type's values can be held, passed, matched and read anywhere.
Only making one is limited. A spread of a sealed value gives its plain
payload, so an edited copy can't skip the function that checks it. An alias
can't be sealed, because any value of its type is one already.

## Static values

An `impl` can give a type a value named with `static`. Read it through
the type. The program computes it the first time it is needed and shares
that result across reads. Static values and methods on the same type need
different names.

```gcsl
type Batch = distinct Int
impl Batch { static size = 16 }
Batch.size    # 16
```

A generic type shares a static value across its type arguments. The
initializer cannot use the `impl`'s type parameters.

## Giving an expression a type

An ascription gives an expression a type, written after it with a `:`, in
parentheses. The expression must fit the type, and its value then has that
type:

```gcsl
let mut jobs = (1: Int)
jobs := jobs + 1
let window = { width = 3; height = 4 }
[jobs, (window: { width: Int })]    # [2, { width = 3 }]
```

Without the ascription, `jobs` would have the literal type `1` until it was
changed. An object given a type this way loses the fields the type doesn't
list, as it does when a binding's type is written. A field written in
place that the type would lose is reported as a likely typo.

An ascription is never a cast: an expression that doesn't fit the type is
an error, and a plain value can't be given a distinct type this way:

```text
error: this is a `String`, which does not fit `Version`
  ╭▸ input.gcsl:2:2
  │
2 │ ("1": Version)
  │  ━━━  ─────── the type it is given
  │
  ╰ note: a type written for an expression must be one it fits
```

Make a value of a distinct type with its name and braces instead.
