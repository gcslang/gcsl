---
title: If and Match
type: reference
description: How GCSL 2's if and match choose between values, what they
  give, how match checks that every case is handled, and how assignments in
  a branch take effect.
related:
  - gcsl2/language/types
  - gcsl2/language/loops
  - gcsl2/language/when-values-are-computed
---

`if` chooses between values by a condition, and `match` by a value's type.
Both are expressions: each gives the value of the branch it chooses. This
page lists how they are written and what they do.

## `if`

```gcsl
let verbose = false
let debug = true
let level = if debug { 3 } else if verbose { 2 } else { 1 }    # 3
```

The condition is a `Bool`, written without parentheses. Nothing else counts
as true or false: `if 1 { … }` is an error.

A `{` after the condition always starts the body, so a condition can't
contain a block unless the block is in parentheses:
`if ({ let n = count * 2; n > 10 }) { … }`.

`else` can start a line of its own: a line that starts with `else`
continues the `if` above it.

```gcsl
let verbose = false
let debug = true
let level = if debug {
    3
}
else if verbose {
    2
}
else {
    1
}
level    # 3
```

An `if` without `else` gives `none` when its condition is false. Its type
is the union of what its branches give, so `if c { 1 }` has the type
`1 | None`:

```gcsl
let debug = false
let level = if debug { 3 }
level == none    # true
```

But if the branch gives `{}`, or never finishes, an `if` without `else`
gives `{}`. A branch that only throws, asserts or assigns gives `{}`, so
an `if` written for its check is a statement like any other. In
`for p in ports { if p < 0 { throw "negative" } }`, the loop's body gives
`{}`, so the loop is a guard rather than a loop that collects a list: see
[Assertions and Guards](~gcsl2/language/assertions-and-guards).

Only the branch chosen is computed:

```gcsl
if true { 1 } else { 1 // 0 }    # 1
```

## `match`

`match` takes a value and a list of arms. Each arm is a type, then `=>`,
then the arm's value. The first arm whose type holds the value is chosen:

```gcsl
let source = if true { "git" } else { "tarball" }
let fetch = match source {
    "git" => "clone"
    "tarball" => "download"
}
```

Arms are separated by line breaks or `;`. An arm's type can be any type,
such as:

- a type name: `Int`, `Float`, `Bool`, `String`, `None`, or a declared
  type's name, such as a distinct type or an enum's member,
  `Toolchain::C`; see [Enums](~gcsl2/language/enums);
- a literal: a number, a string, `true`, `false`, or `none`;
- an object type, which takes objects with those fields, of those types:
  `{ kind: "git" }`;
- a tuple type, which takes lists of that length: `[Int, Int]`;
- a union of these: `1 | 2 | 3`, `String | None`;
- `else`, which takes whatever the arms above did not.

An object type tells apart objects that differ in a field, even when the
objects were never given a type:

```gcsl
let sources = [{ kind = "git"; url = "https://example.com/a.git" }, { kind = "tarball"; path = "a.tar" }]
for source in sources {
    match source {
        { kind: "git" } => "clone {source.url}"
        { kind: "tarball" } => "unpack {source.path}"
    }
}    # ["clone https://example.com/a.git", "unpack a.tar"]
```

Testing an arm computes only the fields it looks at. See
[Types](~gcsl2/language/types) for what a test can tell apart.

An arm's value is an expression. To change a binding in an arm, put the
assignment in braces: `Int => { total += 1 }`.

If the matched value is a name, the arm sees it narrowed to what the arm
takes:

```gcsl
let found = if true { 3 } else { none }
match found {
    None => 0
    Int => found * 2    # found is an Int here
}
```

A field listed by its key works like a named field. After the first
arm takes the strings, the remaining values at key `1` are integers.

```gcsl
fn read(row: { [1]: String | Int }) {
    match row {
        { [1]: String } => 0
        else => row[1] + 1
    }
}
read({ [1] = 3 })    # 4
```

A literal arm takes only values of its own type: `1` takes the integer
`1`, not the float `1.0`.

### Every case must be handled

A `match` must have an arm for every value the matched value could be.
One that doesn't is an error that names the type left over:

```text
error: this `match` does not handle every value
  ╭▸ input.gcsl:2:7
  │
2 │ match mode { "debug" => 1 }
  │       ━━━━ this can also be `"release"`
  │
  ╰ help: add an arm for what is missing, or an `else` arm
```

An `Int` or a `String` matched against some literals still needs an arm
for the rest, such as `Int` or `else`. Objects are handled member by
member: with the sources above, an arm for each `kind` is enough. A value
of an enum's type always needs an `else` arm, because code elsewhere can
add members to the enum.

An arm that can never run, because the value is never of its type or the
arms above took all of it, is a warning. An arm is not warned about when
the only reason it can't run is a literal type that was worked out, rather
than written:

```gcsl
let level = 5
match level {
    1 | 2 => "quiet"
    else => "loud"
}
```

`level` can only be `5`, but the first arm is there for whatever `level` is
made later. Had `level` been declared `let level: Int = 5`, and narrowed to
`5` by a condition, the first arm would be a warning. An arm after `else`
is always a warning.

A `match` must still handle every value its matched value can have, so
`match level { 5 => "five" }` is accepted.

## Branches that change bindings

A branch can change a `mut` binding from outside it. After the `if` or
`match`, the binding has the value the chosen branch left it with:

```gcsl
let mut jobs = 1
let fast = true
if fast { jobs := 8 }
jobs    # 8
```

If the binding's type isn't written, its type after the `if` or `match`
is the union of the types the branches leave it with. See
[Bindings](~gcsl2/language/bindings).

This changes nothing that already used the old value, and computes
nothing: `jobs` after the `if` is computed only when it is needed, by
computing the condition, then the chosen branch's value. A branch that
changes a binding is still unordered and lazy.

An `if` or `match` used as a statement must change a binding, or leave a
loop with `break` or `continue`. One that does neither would never be
computed, and is reported as an unused value.
