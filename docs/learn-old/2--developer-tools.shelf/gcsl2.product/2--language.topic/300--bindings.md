---
title: Bindings
type: reference
description: How GCSL 2 declares fields and locals, makes them changeable
  with mut, changes them with := and compound assignment, gives them types,
  takes values apart with patterns, writes names, and resolves the names a
  program uses.
related:
  - gcsl2/language/objects
  - gcsl2/language/statements-and-lines
  - gcsl2/language/when-values-are-computed
---

A binding gives a value a name. GCSL 2 has two kinds: a **field**, which
becomes part of the object its block gives, and a **local**, which only the
block's own code can use. [Objects](~gcsl2/language/objects) explains how
fields make up an object.

## Declarations

| Statement | Declares | Can change |
|---|---|---|
| `x = 1` | A field | No |
| `mut x = 1` | A field | Yes |
| `let x = 1` | A local | No |
| `let mut x = 1` | A local | Yes |

```gcsl
let border = 2
width = 100 + border * 2
height = 50 + border * 2
```

This file declares two fields, `width` and `height`, and a local, `border`,
which its object doesn't include. In a [module](~gcsl2/language/modules),
where the files of a directory share one scope, a local at the top level of
a file is private to that file.

`=` needs a space on each side, like every operator. A name can end in `+`
or `-`, so `x+= 1` would otherwise read as a declaration of `x+`.

### Types

Without a written type, a binding has its value's type, exactly: after
`mode = "debug"`, `mode` has the type `"debug"`, which holds only that
string. See [Types](~gcsl2/language/types).

A type can be written after the name. The value must have that type, or be
an `Int` where a `Float` is written, which is converted:

```gcsl
let ratio: Float = 1    # 1.0
```

The types that can be written are `Int`, `Float`, `Bool`, `String`, and
`None`.

## Changing a binding

A binding declared with `mut` can be changed with `:=`, or with a compound
assignment, which applies an operator to its value:

```gcsl
let mut total = 10
total := total * 2
total += 1          # total := total + 1
```

The compound assignments are `+=`, `-=`, `*=`, `/=`, `//=`, `%=`, and `**=`.
A plain `=` never changes a binding: it always declares one.

Changing a binding changes what its name refers to from then on, and
nothing else. A binding that used the old value keeps it:

```gcsl
let mut n = 1
let before = n
n := 5
before * 10 + n    # 15: before is still 1
```

A field declared with `mut` can change while its block runs. The object
holds its last value, and never changes afterward.

A branch of an `if` or a `match`, and the body of a loop, can change a
binding too, and stay as lazy as the rest of the program. See
[If and Match](~gcsl2/language/if-and-match) and
[Loops](~gcsl2/language/loops).

### The type of a changing binding

A binding whose type isn't written takes the type of whatever is assigned
to it. At each point, it has the type of the value it was last given:

```gcsl
let mut version = 1
let first = version
version := "1.2"
"{first}, then {version}"    # "1, then 1.2"
```

After a branch that changes it, a binding has the union of the types the
branches leave it with. After a loop, it has the union of the types every
iteration can leave it with, and of its type before the loop, with literal
types widened, so `"debug"` becomes `String`. That lets a binding start
empty and be filled in:

```gcsl
let mut found = none
for size in [3, 8, 5] {
    if size > 4 { found := size }
}
match found {
    None => "none fit"
    Int => "found {found}"    # "found 5"
}
```

A `mut` field's type in its object is the type of its last value, so
`mut mode = 1` followed by `mode := "release"` gives
`{ mode = "release" }`, whose field is a `String`.

A binding whose type is written keeps that type. Every value given to it
must fit the type, and an `Int` given to a `Float` binding is converted.
Anything else is an error at the assignment:

```text
error: `count` is declared as `Int`, so it cannot become a `String`
  ╭▸ input.gcsl:2:10
  │
1 │ let mut count: Int = 0
  │              ───── declared as `Int` here
2 │ count := "3"
  │          ━━━
  │
  ╰ note: a binding with a written type keeps it, so that code using it stays correct
```

When a use of a binding fails because an assignment gave it a type its
declaration didn't have, the diagnostic also points at that assignment.
This program fails:

```gcsl
let mut port = 80
let secure = true
if secure { port := "https" }
port + 1
```

The diagnostic shows where `port` became a `String`:

```text
error: `+` works on numbers, strings and lists, not `String | Int`
  ╭▸ input.gcsl:4:1
  │
3 │ if secure { port := "https" }
  │             ─────────────── `port` is given a `String` here
4 │ port + 1
  ╰╴━━━━ this is `String | Int`
```

## Taking values apart

A pattern after `let` declares several locals at once, from the parts of
one value.

An object pattern names fields, separated by `;` or line breaks, and
declares a local for each:

```gcsl
let package = { name = "zlib"; version = 2 }
let { name; version } = package
"{name} {version}"    # "zlib 2"
```

A list pattern takes items by position. `...` before the last name takes
the items left, as a list:

```gcsl
let [first, ...rest] = [1, 2, 3]    # first is 1, rest is [2, 3]
```

Without `...`, the list must have exactly as many items as the pattern
names; with it, at least as many. A list that doesn't fit is an error. A
list pattern can hold other patterns: `let [[a, b], { name }] = pairs`.

Each name is computed only when it is needed, like any binding, so taking
a value apart computes nothing. A list's length is checked when one of the
pattern's names is first needed.

A pattern declares locals only: it can't take a field's place, be `mut`,
or have a type, and it can't rename a field. `for` takes the same patterns;
see [Loops](~gcsl2/language/loops).

## Shadowing

Declaring a name that already exists makes a new binding, which hides the
old one from then on, in the same block or an inner one. A binding's value
is checked before the binding exists, so the old binding is still visible
in it:

```gcsl
let data = 2
let data = data * 10    # 20
```

A binding can't use itself, and a name can't be used before it is
declared.

## Scope

A name can be used from its declaration to the end of the block that
declares it, including in blocks inside that one. A file is a block, too.

A spread adds fields to its block, but never names. See
[Objects](~gcsl2/language/objects).

## Names

A name starts with a letter or `_`, and continues with letters, digits,
`_`, `-`, and `+`, so that package names such as `zlib-ng-devel` and
`build-essentials-c++` need no quoting. That is why operators need spaces:
`a-b` is a name, and `a - b` a subtraction.

Any other name can be written in backticks, which allow anything except a
backtick, a line break or `@`:

```gcsl
`rust-1.83` = 1
`let` = 2
```

Backticks change only how a name is written: `` `zlib` `` and `zlib` are the
same name. A name that is also a keyword, such as `let`, needs them.

`$` is reserved for names computed from values, and `@` for naming a
definition by its kind, as in `test@boots`.

### Names that are not defined

Using a name that refers to nothing is an error. When the name contains a
`+` or `-` and reads as names and numbers joined by them, the diagnostic
offers the spaced form as a fix:

```text
error: `i+1` is not defined
  ╭▸ input.gcsl:2:1
  │
2 │ i+1
  │ ━━━
  │
  ╰ note: names can contain `-` and `+`, so `i+1` is one name
help: to use the operators, add spaces around them
  ╭╴
2 - i+1
2 + i + 1
  ╰╴
```

Otherwise, a name spelled like one that exists is suggested instead.

## Warnings

- A local that is never used is reported, because it is never computed.
  Start its name with `_` to show that this is deliberate, as in `_spare`.
- A binding declared with `mut` that never changes is reported, with a fix
  that removes `mut`.
- A value given to a local that is changed again before it is used is
  reported.
