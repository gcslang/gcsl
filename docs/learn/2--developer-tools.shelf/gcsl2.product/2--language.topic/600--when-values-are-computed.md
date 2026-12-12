---
title: When Values Are Computed
type: concept
description: Why GCSL 2 computes a binding or field only when something
  needs it, and at most once, and what that means for errors, warnings, and
  the programs you write.
related:
  - gcsl2/language/bindings
  - gcsl2/language/objects
  - gcsl2/language/failure-and-laziness
---

GCSL 2 computes a value only when something needs it. A binding or a field
is computed the first time its value is used, and never again: every other
use shares the first result. A value that nothing uses is never computed at
all.

## Why

GCSL 2 is used to describe things, such as packages and test machines, as
well as to do things. A description often holds far more than any one use
needs. When a tool asks for one package from a large file of them, only the
values that package depends on are computed. Programs stay quick however
much they describe, without their authors arranging it.

Code that only computes values has no effects that could happen in the
wrong order, so computing it later, or not at all, never changes a
program's meaning, only how much work it does.

Ordered code runs when execution reaches it, even if nothing uses its
result. Calls run in source order unless you explicitly group independent
work in a [parallel block](~gcsl2/language/functions#independent-work-with-parallel). See
[Unordered and ordered functions](~gcsl2/language/functions#how-ordered-code-runs).

## What it means

**An error in a value nobody uses never happens.** This program gives `1`:

```gcsl
let sizes = { small = 1; broken = 1 // 0 }
sizes.small
```

The checker still reports every mistake it can find before the program
runs, such as a wrong type, whether or not the value is used. Only errors
that depend on the values themselves, such as dividing by zero, wait until
the value is computed. How such a failure meets `try` and `catch` is on
[Failure and Laziness](~gcsl2/language/failure-and-laziness).

**A binding nobody uses is a warning**, because it does nothing:

```text
warning: `x` is never used
  ╭▸ input.gcsl:1:5
  │
1 │ let x = 1 // 0
  │     ━
  │
  ╰ note: so it is never computed
```

**An expression on its own is an error** unless it is its block's value,
a [guard](~gcsl2/language/assertions-and-guards#guards), or ordered,
because it would never be computed. See
[Statements and Lines](~gcsl2/language/statements-and-lines).

**A value used twice is computed once.** A spread copies the fields of an
object without computing them, and the copy shares them with the original.

**A list's items, and its length, are computed as far as they are
needed.** Each item is computed the first time something needs it, so
`[1 // 0, 2][1]` gives `2`. With an unordered test, `xs.filter(test).first()`
stops at the first item that passes. With an
[ordered test](~gcsl2/language/iterable-methods#how-much-is-computed),
`filter` tests every item before `first()` runs.
Joining, slicing, and spreading lists share their items.
See [Lists and Ranges](~gcsl2/language/lists-and-ranges).

**Only the branch chosen is computed.** An `if` or a `match` computes its
condition, or the value it matches, then the branch it chooses, and
nothing else.

**Changing a binding in a branch or a loop computes nothing.** After an
`if` that changes `x`, the value of `x` depends on the condition, and is
computed, by computing the condition and then the branch chosen, only when
`x` is needed. A loop that changes bindings runs only when one of them, or
the list it collects, is needed, and computes only what decides how far it
goes. See [If and Match](~gcsl2/language/if-and-match) and
[Loops](~gcsl2/language/loops).

## Showing a value

`gcsl2 run` shows the whole of a program's value, so it computes every field
of it, however deeply nested. An error in any field of the value shown is
reported. A field that is replaced, or a local that is never used, isn't
part of the value, so it is still never computed.

To see which reads can cause work without running your program, use the
[editor explanations](~gcsl2/getting-started/checking-programs#find-out-why-work-is-needed).
If you embed GCSL 2, you can also
[profile a request](~gcsl2/getting-started/embedding-gcsl#find-out-why-a-value-ran)
to see which reads actually did.
