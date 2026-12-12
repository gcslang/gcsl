---
title: Extern Declarations
type: concept
description: How extern declarations name GCSL 2 host operations, opaque
  types, and the runtime primitives and types that the standard library
  uses.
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

The checker checks code that uses these as it checks any other code.
Plain `extern` names the host. You can also write `extern "host"`
explicitly.

## Runtime primitives

The standard library uses `extern "builtin"` to declare functions that
the runtime supplies. A primitive runs without a host, is always
unordered, and computes its arguments only as far as it needs them.
The checker checks the declaration against the runtime's signature. A
declaration can have type parameters, each standing where the primitive
takes or gives a value of any type, as in `fn listNext<T>(list: List<T>):
[T, List<T>]?`. A call of a primitive given a callable throws what the
callable throws.

The primitives `map`, `filter`, `mapValues`, and `listPulled` keep their
callback to run later. If you declare one of them yourself, mark that
parameter [`escaping`](~gcsl2/language/functions#callable-parameters).

```gcsl
import "builtins"
builtins.listLength([10, 20, 30])
```

You can import `"builtins"` or write a primitive's declaration in your
own file. These are the library's own tools and carry no promise of
stability. Use the library's ordinary methods, such as `items.len()`,
when you want its public interface.

## Runtime types

`extern "builtin" type` declares a type that the runtime provides and
represents itself. The prelude declares the only one,
[`Bytes`](~gcsl2/language/bytes):

```gcsl
extern "builtin" type Bytes
```

Every declaration of a runtime type names the same type, so a file that
writes this declaration itself gets the prelude's `Bytes`. A name the
runtime doesn't provide is an error at the declaration. A runtime type
can't take type parameters or a meaning, and a host can't bind it.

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

If the host will run an expression after it answers the call, declare
an [escaping thunk](~gcsl2/language/functions#thunk-parameters).

```gcsl
extern fn schedule(escaping body: Thunk<Int>) -> {}

let n = 21
schedule(n * 2)
```

Here the host receives a callable with no arguments. It can keep that
callable, answer `schedule`, and get `42` when it runs the body later.
Running this example requires a host that implements `schedule`.
See [Run a callable from the host](~gcsl2/getting-started/embedding-gcsl#run-a-callable-from-the-host).

Use [`inspect.isPure`](~gcsl2/language/inspection) to ask whether GCSL
can guarantee that a callable needs no host operation. An unordered
function can still need the host.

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

`extern` introduces a function or type declaration, with an optional
provider in quotes before `fn` or `type`. It can still be an ordinary
name. For example, `extern = 1` declares a field named `extern`.

## What runs

When a program reaches an operation, it hands the call to the host.
`gcsl2 run` supplies the standard operations. If the program uses a
host operation with no binding, the command reports it while loading
the program.

```text
error: no host performs `:compile`
  ╭▸ build.gcsl:3:8
  │
3 │ main = compile("main.c")
  ╰╴       ━━━━━━━ this uses it
```

An `extern fn` declared with `->` is ordered, and can be called only from
ordered code. See
[Unordered and ordered functions](~gcsl2/language/functions#unordered-and-ordered-functions).
