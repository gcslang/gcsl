---
title: Inspecting GCSL Values
type: concept
description: How the inspect module reads definitions, arguments, properties
  and types, compares identities, and explains the result of an expression.
related:
  - gcsl2/language/kinds
  - gcsl2/language/properties
  - gcsl2/language/types-as-values
  - gcsl2/language/when-values-are-computed
---

Import `"inspect"` to ask how a value was made. For example, a test
runner can read a test's timeout and target before it decides whether
to run the test.

```gcsl
import "inspect"

property timeout(seconds: Int)

defkind test(name: String, body: Thunk<String>) {
    testName = name
    target = inspect.args(body)["target"]
    seconds = inspect.property(body, timeout)?.seconds ?? 10
}

#[timeout(30)]
test boots(target: String) { target }

test@boots("arm")
```

This gives `{ testName = "boots"; target = "arm"; seconds = 30 }`.
The kind never calls `body()`. It reads the argument and the property
from the thunk that holds the body.

## Definitions and their arguments

`inspect.definition(f)` gives the kind, name, directory, file, and line of
a definition. The first line of a file is line 1. A lambda has no
declaration, so the result is `none`.

For a [kind](~gcsl2/language/kinds), the entry that you call and the
thunk that the kind receives refer to the same declaration. In the
example above, `inspect.definition(test@boots)` and
`inspect.definition(body)` both give `"test"` as the kind and `"boots"`
as the name.

`inspect.property(f, p)` reads a [property](~gcsl2/language/properties)
by its declaration. An ordinary property gives its record or `none`.
A repeated property gives a list in the order you wrote the records,
or `[]` if you supplied none.

`inspect.args(body)` gives an object of the named arguments fixed in
the thunk. Each value stays lazy until you read it. A default supplies
the value of an omitted argument. A pattern without a parameter name
has no field. A call-only parameter can't be stored in the thunk.
Declare a callback `escaping` if the kind needs to keep it. A callable
with no fixed arguments gives `{}`.

## What a callable accepts

`Callable` holds any function or lambda. It lets you inspect callables
that take different arguments. To call one, you need to know its
callable type.

```gcsl
import "inspect"

fn label(name: String, suffix: String = ".log"): String {
    "{name}{suffix}"
}

let p = inspect.parameters(label)
[p[0].name, p[1].hasDefault, p[1].`type` == String]
```

This gives `["name", true, true]`. Each parameter has a name, a type,
and a flag that tells you whether it has a default. The list follows
declaration order. A parameter without a name gives the empty string.
For a generic function, give the function its types as usual. Inspection
shows each type parameter's declared bound, or `Any` if it has none.

Three questions about a function have separate answers.

- `inspect.isOrdered(f)` tells you whether a call has to run in order.
- `inspect.isPure(f)` tells you whether GCSL can guarantee that a call
  needs no host operation. A function that calls an unknown callback
  lacks that guarantee.
- `inspect.throws(f)` gives the type of the errors a call can throw.
  It gives `Never` if the function throws nothing. If the errors depend
  on a callback parameter, it gives `Error`, even for a thunk with
  that argument fixed.

## Types

Pass a [type value](~gcsl2/language/types-as-values) to ask about a
declaration without constructing a value of that type.

```gcsl
import "inspect"

type Shape = enum
type Shape::Circle = { radius: Float }
type Path = distinct String

[inspect.members(Shape), inspect.payload(Path) == String]
```

This gives `[[Shape::Circle], true]`. The members include explicit
declarations in other directories that the program loads. The payload
of a distinct type or an enum member is the type immediately underneath
it. Other types give `none` for the payload.

`inspect.name(T)` gives the declared name, including the module when
known, or `none` for a type without a declaration. `inspect.fields(T)`
gives an object mapping field names to types for an object type, or
`none` otherwise. `inspect.implements(T, Trait)` tells you whether an
implementation of the trait applies to the type.

## Identity and contents

`inspect.identity(x)` gives a hexadecimal string that identifies how
GCSL makes `x`. It leaves `x` lazy. Two expressions can give the same
answer by different calculations.

`inspect.identical(a, b)` computes both values in full and compares
their contents, ignoring any `Equatable` implementation.
`inspect.raw(x)` computes the value and gives GCSL's own debug
representation, ignoring any `Debug` implementation.

## Explaining an expression

Use `inspect.explain` to run a thunk and see how its parts contributed
to its result. The same information travels through a function that
takes the expression as a [thunk](~gcsl2/language/functions#thunk-parameters).

```gcsl
import "inspect"

fn check(t: Thunk<Bool>) { inspect.explain(t) }

let n = 4
let e = check(n + 1 == 9)
[e.value, e.text, e.parts.map(p => [p.text, p.value])]
```

The result is `[false, "n + 1 == 9", [["n + 1", 5], ["9", 9], ["n", 4]]]`.
The operands of the outer comparison come first, then the names they
read. Each part shares its value with that invocation of the thunk.
Reading the text of an operand that the expression skipped leaves the
operand lazy. Asking for its value can still run it or raise an error.

GCSL records parts for a wrapped argument and for a lambda whose body
is one expression. For another thunk you get the value, the source
text of the body and an empty list of parts.
