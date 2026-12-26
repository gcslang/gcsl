---
title: Failure and Laziness
type: concept
description: How failures and catching work in GCSL 2, which computes values
  only when they are needed, covering where a failure is handled, how a try
  settles its result before choosing a side, values that fail once and
  remember it, and the one way a program can differ from a strict one.
related:
  - gcsl2/language/when-values-are-computed
  - gcsl2/language/errors
  - gcsl2/language/assertions-and-guards
---

GCSL 2 [computes a value only when something needs
it](~gcsl2/language/when-values-are-computed). Code can also fail, and a
`try` can catch the failure. These two meet in a way designed so that you
can mostly forget about the first: a program gives the same answer it would
in a language that computes everything as soon as it is written, except that
a failure in a value nobody needs never happens.

The rules on this page make that hold. Each is there because, without it,
when a value happened to be computed would change which `catch` ran.

## A failure is handled where its code is written

A value defined outside a `try` and first needed inside it is not that
`try`'s failure. This program fails with the index error, rather than giving
`0`:

```gcsl
let xs: List<Int> = [1, 2]
let bad = xs[5]
let x = try bad catch 0
x
```

In a language that computes `bad` where it is written, the failure happens
on the second line, before the `try` exists. GCSL 2 computes `bad` only
when the `try` needs it, but the failure still belongs to the second line,
so the `try` doesn't catch it. The checker points to the declaration of
`bad`. Put the `try` around the operation that can fail. If each caller
needs to choose its own fallback, put the operation in a function.

```gcsl
let xs: List<Int> = [1, 2]
fn read(): Int { xs[5] }
try read() catch 0
```

Each value remembers the `try` that was running where it was made, if any.
However late the value is computed, a failure in it goes to that `try`, if
it is still running, or to the nearest `try` around that one that is.
The rule also holds when an argument waits for a host. GCSL 2 can compute
another argument while it waits. Whether the host answers immediately or
later has no effect on which `catch` handles a failure in that argument.

## A try is lazy

A `try` is computed when its value is first needed, like any other
expression. Nothing on this line runs until `value` is needed, and the
`catch` runs only if the `try` fails:

```gcsl
fn expensive(n: Int): Int { 84 // n }
fn fallback(): Int { 0 }

value = try expensive(2) catch fallback()
```

A `try` with ordered code in it, in its body or its `catch`, runs where it
is written instead, as other ordered code does, and catches the failures
of the ordered calls in its body. See
[Unordered and ordered functions](~gcsl2/language/functions#how-ordered-code-runs).
A `try` around ordered code that can't fail is warned about as any `try`
around code that can't fail is: its `catch` never runs.

## A try settles its result before choosing a side

Laziness could let part of a `try`'s result fail after the `try` has chosen
its side. Then the program would get half of the body's value and fail
later, where a strict language would have given the `catch`'s value. So
when a `try`'s value is first needed, it computes the parts of its result
that it started and that can fail. Then it gives its body's value, or its
`catch`'s, whole:

```gcsl
let xs: List<Int> = [1, 2]
let config = try { { host = "h"; port = xs[5] } } catch { { host = "localhost"; port = 80 } }
[config.host, config.port]    # ["localhost", 80]
```

The `try` gives the fallback object, never the first object with its `host`
alone.

A `try` leaves some parts alone, and they stay lazy:

- **Parts that can't fail.** The checker knows which parts can, from the
  [errors each part can throw](~gcsl2/language/errors#the-errors-code-can-throw).
  So a `try` around an endless lazy structure that can't fail finishes.
- **Values that are only referred to, and were made elsewhere.** Their
  failures are not the `try`'s.
- **Callables in the result.** A callable's body runs when it is called,
  wherever that is.
- **Locals that nothing refers to.** They are never computed at all.

### A try finds the length of a list it made

A list's length is a part of it that can fail, when the list is made by a
`filter` whose test can fail. So a `try` whose result is such a list runs
the test on every item before it chooses a side, even if nothing reads
more than the first item afterward:

```gcsl
fn check(n: Int): Bool {
    if n == 3 { throw "three" }
    n > 1
}

let found = try [1, 2, 3, 4].filter(check) catch []
found    # [], because the test failed on 3
```

Without this, the `try` would give the list, and a failure found later,
when something read as far as the third item, would escape it. A `try`
whose result is not the list, but an item of it, tests only as far as
that item:

```gcsl
fn check(n: Int): Bool {
    if n == 3 { throw "three" }
    n > 1
}

let first = try [1, 2, 3, 4].filter(check).first() catch none
first    # 2: the test never reached 3
```

So a `try` around a lazy list whose test can fail makes it eager. A test
that can't fail, such as `n => n > 1`, leaves the list lazy.

## A failure in a value nobody needs never happens

This is the one way a program differs from a strict one. A local that
nothing uses is never computed, so its failure never happens, even inside a
`try`:

```gcsl
let xs: List<Int> = [1]
let y = try { let _unused = xs[9]; 5 } catch 0
y    # 5
```

A guard is the way to make a check happen whether or not anything uses its
result: see [Assertions and Guards](~gcsl2/language/assertions-and-guards).

## A failed value remembers its failure

A value whose computation fails is not computed again. Needing it a second
time gives the same error, with the same trace, so a failure is reported
the same way however many things need the value.

The same holds for a list whose length fails part of the way through. The
items found before the failure can be read, and anything that needs the
list past it gives the same failure, where the list was made:

```gcsl
fn check(n: Int): Bool {
    if n == 3 { throw "three" }
    n > 1
}

let found = [1, 2, 3, 4].filter(check)
found[0]    # 2; `found.len()` fails with "three"
```

## Callables made inside a try

A `try` leaves the callables in its result alone, so a failure in a value
that one of them reads, made inside the `try`, happens only when the
callable is called. By then the `try` has finished and can't catch it. The
failure goes to the nearest `try` around the place the value was made that
is still running, and otherwise ends the program, as a failure in a value
made outside any `try` does.

## Aborts

An [abort](~gcsl2/language/errors#aborts) stops the evaluation when it
runs. No `catch` handles it, even when an `abort` expression gives an
`Error` as its reason.
