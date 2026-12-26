---
title: Assertions and Guards
type: reference
description: How to check a condition in GCSL 2 code with assert, what its
  report of the condition's parts shows, how it narrows types, and how
  guards, the statements written for the checks they make, run before
  their block gives its value.
related:
  - gcsl2/language/errors
  - gcsl2/language/failure-and-laziness
  - gcsl2/language/statements-and-lines
---

`assert` checks that a condition holds, and throws an error if it doesn't.
It is a statement written for the check it makes: a guard, which runs
before its block gives its value.

## `assert`

`assert` takes a `Bool`. If it is `false`, `assert` throws
`Error::Assertion`:

```gcsl
fn half(n: Int): Int {
    assert n % 2 == 0
    n // 2
}

half(10)    # 5
```

A message after a comma is added to the report. An
[error](~gcsl2/language/errors) after the comma is thrown in place of
`Error::Assertion`:

```gcsl
let vm = { status = "running"; cpus = 4 }
let port = 8080

assert vm.status == "running"
assert vm.cpus == 4, "the VM has the wrong number of CPUs"
assert port > 0, Error::BadPort{ port = port }
x = port
```

### The report

`Error::Assertion` carries the condition as written, each of its parts with
its value, the message, and a report of them, which is its message. The
parts are the operands of the condition's outermost operator, and the names
inside them. A part whose text is its value, as a literal's is, is left
out. This program fails:

```gcsl
let vm = { status = "stopped"; cpus = 2 }
assert vm.cpus == 4, "the VM has the wrong number of CPUs"
x = 1
```

The report looks like this:

```text
error: assertion failed: vm.cpus == 4
         the VM has the wrong number of CPUs
         vm.cpus is 2
         vm is { status = "stopped"; cpus = 2 }
  ╭▸ input.gcsl:2:1
  │
2 │ assert vm.cpus == 4, "the VM has the wrong number of CPUs"
  ╰╴━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ this was thrown, and nothing caught it
```

When the condition compares two long values for equality, such as long
strings or objects, the report also shows where they first differ, with a
mark under the first character that does.

The parts are computed again for the report, where the condition is false,
so a report costs nothing while assertions hold. Unordered code gives the
same value each time it is computed.

### Narrowing

After an `assert`, the condition holds for the rest of the block, so it
narrows types as an `if` does:

```gcsl
fn next(x: Int?): Int {
    assert x != none
    x + 1
}

next(1)    # 2
```

An `if` whose branch always throws or aborts narrows the code after it in
the same way:

```gcsl
fn next(x: Int?): Int {
    if x == none { throw "no x" }
    x + 1
}

next(1)    # 2
```

## Guards

A guard is a statement that must run before its block gives a value.
An `assert`, a `throw`, an `abort`, and a call that gives `Never` are
guards. A standalone call that gives `{}` is a guard too, even if it
cannot throw. You can move a check into a helper without having to
declare which errors the helper can throw.

An `if`, `match`, or loop used as a statement runs as a guard when
it contains a guard. Only the chosen branch runs. In this example the
call to `stop()` ensures that the addition only runs when there's a port.

```gcsl
fn stop(): Never { abort "no port configured" }

fn next(port: Int?): Int {
    if port == none { stop() }
    port + 1
}
```

**Every guard in a block runs before the block gives its value**, in the
order written. A guard protects the whole block: reading a field declared
above a guard still runs the guard first. This program fails, though `a`
is declared above the guard:

```gcsl
o = { a = 1; if a == 1 { throw "a must not be 1" }; b = 2 }
x = o.a
```

A loop can guard a result even when the loop's body gives `{}`.
`checkPorts` checks every port before its caller can read the first one.
This call fails when the loop reaches `0`.

```gcsl
fn checkPorts(ports: List<Int>): List<Int> {
    for port in ports { assert port > 0 }
    ports
}

checkPorts([80, 0])[0]
```

**A guard is as lazy as the call it is in.** Writing a call runs nothing.
When its result is first needed, its guards run, and then the result is
given. Fields stay lazy. This program gives `1`, because nothing needs the
result of `check`:

```gcsl
fn check(n: Int): Int {
    if n < 0 { throw "negative" }
    n
}

let _unused = check(-1)
1
```

In a function's body, guards run in order with the `return`s around them,
so a guard after a `return` that is taken doesn't run.

**A `let` is never a guard.** `let y = xs[10]` that nothing uses never
runs.

**A plain expression that gives a value other than `{}`, and isn't used, is
still an error**, even if it can throw: see
[Statements and Lines](~gcsl2/language/statements-and-lines). To check that
an expression doesn't fail, assert something about its value.

This includes a `for` that collects a list. Computing the list wouldn't run
any of its items, so `for x in xs { check(x) }` written as a statement is
an error. A body that gives `{}` collects nothing. An `if` without `else`
whose branch only throws, asserts, assigns or never finishes gives `{}`,
so this loop is a guard:

```gcsl
fn stop(): Never { abort "negative" }

fn checkAll(xs: List<Int>): Int {
    for x in xs { if x < 0 { stop() } }
    xs.len()
}
```

An assignment alone doesn't make a branch or loop a guard, even
when its condition or the value being assigned can throw. Here the
caller only needs the previous value, so the division never runs.

```gcsl
let mut n = 1
let before = n
if 1 // 0 == 1 { n += 1 }
before    # 1
```

Reading `n` after the branch instead would need the condition and
report division by zero. [Ordered calls](~gcsl2/language/functions#how-ordered-code-runs)
still run where they are written.
