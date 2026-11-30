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

`else` must be on the same line as the `}` before it. A line that starts
with `else` is an error, whose diagnostic offers to join the lines.

An `if` without `else` gives `{}` when its condition is false. Its type is
the union of what its branches give, so `if c { 1 }` has the type `1 | {}`.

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

Arms are separated by line breaks or `;`. An arm's type can be:

- a type name: `Int`, `Float`, `Bool`, `String`, or `None`;
- a literal: a number, a string, `true`, `false`, or `none`;
- a union of these: `1 | 2 | 3`, `String | None`;
- `else`, which takes whatever the arms above did not.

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
for the rest, such as `Int` or `else`. A list or an object can only be
taken by `else`.

An arm that can never run, because the value is never of its type or the
arms above took all of it, is a warning.

## Branches that change bindings

A branch can change a `mut` binding from outside it. After the `if` or
`match`, the binding has the value the chosen branch left it with:

```gcsl
let mut jobs = 1
let fast = true
if fast { jobs := 8 }
jobs    # 8
```

This changes nothing that already used the old value, and computes
nothing: `jobs` after the `if` is computed only when it is needed, by
computing the condition, then the chosen branch's value. A branch that
changes a binding is still pure and lazy.

An `if` or `match` used as a statement must change a binding, or leave a
loop with `break` or `continue`. One that does neither would never be
computed, and is reported as an unused value.
