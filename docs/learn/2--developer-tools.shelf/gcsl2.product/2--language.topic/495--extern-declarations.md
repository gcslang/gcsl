---
title: Extern Declarations
type: concept
description: How a host declares the operations and types it provides to
  GCSL 2 programs with extern fn and extern type, what the checker requires
  of each, and what a program that uses them does when no host provides
  them.
related:
  - gcsl2/language/functions
  - gcsl2/language/declaring-types
  - gcsl2/language/traits-and-methods
---

A GCSL 2 program does nothing to the world by itself. Everything that does,
such as writing a file or starting a virtual machine, is an operation that
a host provides: the program that embeds GCSL 2. A host declares its
operations and its types in GCSL 2 source, with no body, using `extern`:

```gcsl
extern type Vm

type Error::BootFailed = { reason: String }

extern fn boot(image: String) -> Vm throws Error::BootFailed
extern fn compile(source: String): String
```

The checker checks code that uses these as it checks any other code. Only
a host can run them. GCSL 2 can't yet be embedded in a program, so no host
provides an operation, and a program that needs the result of one stops
with an error. See [What runs](#what-runs).

## Extern functions

`extern fn` declares an operation. It's a definition in every way except
its body: it has a function type made from its signature, and it can be
called, passed, stored and imported as any function can.

```gcsl
extern fn compile(source: String, flags: List<String> = []): String

fn build(name: String): String { compile("{name}.c", flags = ["-O2"]) }
let compilers = [compile]
```

Because there is no body to infer anything from, the declaration says
everything about the operation:

- **Each parameter has its type written**, unless its default gives one.
- **The result has its type written**, after `:` or `->`. An `extern fn`
  never has a body, so what follows `->` is always its result's type:
  `extern fn write(text: String) -> {}` gives `{}`.
- **`throws` says exactly what it throws.** With no `throws`, the
  operation can't throw. See [Errors](~gcsl2/language/errors).
- **`:` or `->` says whether it is ordered**, as for any function. See
  [Unordered and ordered functions](~gcsl2/language/functions#unordered-and-ordered-functions).

Writing a body for an `extern fn` is an error: declare it with `fn`
instead.

A callable parameter of an `extern fn` is call-only unless it's written
`escaping`, as any function's is. See [Functions](~gcsl2/language/functions).

A lambda given to an operation can't change bindings of the code it's
written in. A host runs a callable it's given separately from the code
that called the operation, so a change could never come back. Giving such
a lambda is an error:

```gcsl
extern fn each(xs: List<Int>, f: (Int): {}): {}

fn sum(): Int {
    let mut count = 0
    let _done = each([1, 2], x => count += x)   # error: it changes `count`
    count
}
```

### Methods

An `extern fn` written in an `impl` block is a method, called on a value
as any method is. This is how a host gives its own types methods:

```gcsl
extern type Handle

type Writer = trait {
    fn write(text: String) -> {}
}

impl Writer for Handle {
    extern fn write(text: String) -> {} throws Error::Io
}

type Error::Io = { path: String; reason: String }
```

A trait's member can't be `extern`: a trait says what methods a type has,
and an `impl` of it gives them.

## Extern types

`extern type` declares a type whose values only its host makes, such as a
handle to a virtual machine or an open file. It has no meaning written,
since a value of it holds the host's data, not GCSL 2 data.

- A value of an `extern type` is a value of no other type. It fits its own
  type and `Any`, so it can be passed, stored, compared with `==`, and
  tested with `is`, but has no fields and no operators.
- `Vm{ … }` is an error. A value comes only from an `extern fn` that gives
  one.
- Methods are given to it with `impl`, as to any type.
- An `extern type` can't take type parameters.

Two values of an `extern type` are equal when the host says they are the
same thing.

## Where extern declarations go

An `extern fn` or `extern type` is declared at the top level of a file, or,
for an `extern fn`, in an `impl` block there. A host provides what it
declares to the whole program, so it can't be declared inside a function
or a block.

`extern` is a word only before `fn`, or before `type` and a name, on the
same line. Anywhere else it is an ordinary name, so `extern = 1` declares
a field named `extern`.

## What runs

An `extern fn` is checked, and its calls are checked, as for any function.
When a program runs, a call of one is handed to the host that provides it.
GCSL 2 has no host yet: the `gcsl2` command provides no operation. A
program that never needs an operation's result runs as usual, and one that
needs it stops with an error that names the operation and the call:

```text
error: no host performs `compile`
  ╭▸ build.gcsl:3:8
  │
3 │ main = compile("main.c")
  ╰╴       ━━━━━━━━━━━━━━━━━ this calls it
```

An `extern fn` declared with `->` is ordered, and can be called only from
ordered code. See
[Unordered and ordered functions](~gcsl2/language/functions#unordered-and-ordered-functions).
