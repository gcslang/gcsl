---
title: When Values Are Computed
type: concept
description: Why GCSL 2 computes a binding or field only when something
  needs it, and at most once, and what that means for errors, warnings, and
  the programs you write.
related:
  - gcsl2/language/bindings
  - gcsl2/language/objects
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

## What it means

**An error in a value nobody uses never happens.** This program gives `1`:

```gcsl
let sizes = { small = 1; broken = 1 // 0 }
sizes.small
```

The checker still reports every mistake it can find before the program
runs, such as a wrong type, whether or not the value is used. Only errors
that depend on the values themselves, such as dividing by zero, wait until
the value is computed.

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
because it would never be computed. See
[Statements and Lines](~gcsl2/language/statements-and-lines).

**A value used twice is computed once.** A spread copies the fields of an
object without computing them, and the copy shares them with the original.

## Showing a value

`gcsl2 run` shows the whole of a program's value, so it computes every field
of it, however deeply nested. An error in any field of the value shown is
reported. A field that is replaced, or a local that is never used, isn't
part of the value, so it is still never computed.
