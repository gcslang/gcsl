---
title: Loops
type: reference
description: How GCSL 2's for and while loops iterate lists, ranges,
  strings, and objects, filter and stop, collect a list, take values apart,
  change bindings while staying lazy, and use memory.
related:
  - gcsl2/language/lists-and-ranges
  - gcsl2/language/if-and-match
  - gcsl2/language/when-values-are-computed
---

`for` runs its body once for each item of a list, range, string, or object,
and can collect what each run gives into a list. `while` runs its body while a
condition holds. This page lists how loops are written and what they do.

## `for`

```gcsl
for x in [1, 2, 3] { x * 10 }    # [10, 20, 30]
```

`for` is an expression: it gives a list of the values its body gives, one
for each iteration. A body that gives `{}`, such as one that only changes
bindings, collects nothing: the `for` gives `{}`, as `while` does, so a
file that ends in such a loop shows nothing.

`for` iterates:

| Value | Each iteration takes | Example |
|---|---|---|
| A list | Each item | `for name in names` |
| A list | Each position and item | `for i, name in names` |
| A range | Each integer | `for i in 0..10` |
| A string | Each code point, as a string | `for c in "abc"` |
| An object | Each field's key and value | `for key, value in config` |

An object needs both names. A range and a string take one name.

`for` also iterates any value whose type implements `Iterable`, such as a
type of your own, taking each item its iterator gives, and its position
too with two names. It iterates a `Stream` in order, taking one name. See
[Traits and methods](~gcsl2/language/traits-and-methods#the-language-s-behaviors).

An object's fields are taken in order. A field declared with a name has
that name, as a string, for its key, and any other field has the value it
was declared with, as [Objects](~gcsl2/language/objects#keys) explains:

```gcsl
for key, value in ({ [80] = "http"; name = "web" }) { [key, value] }    # [[80, "http"], ["name", "web"]]
```

A `{` after what is iterated always starts the body, so iterate a block
written in place by putting it in parentheses:
`for key, value in ({ a = 1 }) { … }`.

### Filters

`if` after what is iterated skips the items for which a condition is
false. A filter narrows types as an `if` does:

```gcsl
for x in [1, none, 3] if x != none { x * 2 }    # [2, 6]
```

### Patterns

A pattern can take each item apart, as in `let`:

```gcsl
for [a, b] in [[1, 2], [3, 4]] { a * b }    # [2, 12]
```

See [Bindings](~gcsl2/language/bindings) for patterns.

## `while`

```gcsl
let mut n = 10
let mut steps = 0
while n > 1 {
    if n % 2 == 0 { n := n // 2 } else { n := 3 * n + 1 }
    steps += 1
}
steps    # 6
```

The condition is a `Bool`, checked before each iteration. `while` gives
`{}`: what it does, it does by changing bindings.

## `break` and `continue`

`break` ends the loop, and `continue` skips to the next iteration. In a
`for`, an iteration that ends with `continue` adds nothing to the list, and
`break` ends the list:

```gcsl
for x in [1, 2, 3, 4, 5] {
    if x == 2 { continue }
    if x == 4 { break }
    x * 10
}
# [10, 30]
```

Both are statements. Either can stand on its own in a loop's body, or in a
branch of an `if` or an arm of a `match` that is a statement in the body.
Anywhere else, such as in a binding's value, either is an error. They
apply to the innermost loop, and have no labels.

Code after a `break` or `continue` that always runs never runs itself, and
is a warning.

## Loops that change bindings

A loop's body can change `mut` bindings from outside it. Each iteration
sees the values the one before left, and after the loop the bindings have
the values the last iteration left:

```gcsl
let mut total = 0
for x in [1, 2, 3] { total += x }
total    # 6
```

If a binding's type isn't written, its type after the loop is the union of
its type before the loop and the types every iteration can leave it with,
with literal types widened. So a binding can start empty and be filled in:

```gcsl
let mut names = []
for package in ["zlib", "curl"] { names += ["lib{package}"] }
names    # ["libzlib", "libcurl"]
```

See [Bindings](~gcsl2/language/bindings).

A loop that changes no binding from outside it and whose list is not used
does nothing, and is reported as an unused value.

## Loops are lazy

A loop is unordered, however it changes bindings, so it is computed only
when something needs what it gives: one of the bindings it changes, or the
list it collects. Even then, running it computes only what decides how far
it goes: the filter, the condition, and the conditions that lead to
`break` and `continue`. Each item, and each value the body gives, is
computed only if it is needed:

```gcsl
let mut last = 0
for x in [1, 1 // 0, 3] { last := x }
last    # 3
```

A loop nothing needs never runs, however long it would take:

```gcsl
let mut n = 0
while true { n += 1 }
5    # 5
```

## Loops and memory

A loop keeps only the values something still needs. Each iteration's values
are freed once nothing refers to them, so a loop such as
`while n < 1000000 { n += 1 }`, whose condition computes each value as the
loop goes, uses the same memory however long it runs.

A loop uses memory in proportion to its length when it keeps a value for
each iteration: the list a `for` collects, or a binding changed in every
iteration that nothing reads until the loop ends. Each of that binding's
values is computed only when needed, and the last one needs the one
before it, so all of them are kept until the last is computed.
