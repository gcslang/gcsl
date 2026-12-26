---
title: Errors
type: reference
description: How GCSL 2 code fails and recovers, covering the Error enum and
  its members, throw, try and catch, the errors each definition can throw,
  throws clauses, what a callable type throws, aborts, and how a failure
  that nothing catches is reported.
related:
  - gcsl2/language/failure-and-laziness
  - gcsl2/language/assertions-and-guards
  - gcsl2/language/enums
---

Code fails by throwing an error. There is one way to fail and one way to
recover: a failure unwinds to the nearest `catch` that handles it, and a
failure nothing handles ends the program. A function whose caller must deal
with a case can instead give a union, such as `Int | Error::NotFound`,
which is an ordinary value.

## Error

Every error is a member of `Error`, an [implicit
enum](~gcsl2/language/enums#implicit-enums) in [the
prelude](~gcsl2/language/the-prelude). A member is its data, and its
message is its debug form unless an `impl` gives a better one:

```gcsl
type Error::NotFound = { path: String }

impl Error for Error::NotFound {
    fn message(): String { "{this.path} was not found" }
}

Error::NotFound{ path = "a.conf" }.message()    # "a.conf was not found"
```

A member can also be created by throwing it, with no declaration. Declare a
member to document it, to give it a message, or to keep an interface
stable.

If a member has a field named `message`, `err.message` reads the field.
Use `Error.message(err)` to call the method. The checker warns once per
member, even if you create it in several places.

The language's own failures are members too. Each has a message:

| Member | Thrown by | Fields |
|---|---|---|
| `Error::IndexOutOfRange` | An index past either end of a list, a string, or [bytes](~gcsl2/language/bytes) | `index`, `length`, `sequence` |
| `Error::SliceOutOfRange` | A slice that reaches past either end | `range`, `length`, `sequence` |
| `Error::DivisionByZero` | `/`, `//`, or `%` by zero | None |
| `Error::NegativeExponent` | An `Int` raised to a negative power | None |
| `Error::NotFinite` | A float result that would be infinite or undefined, or an `Int` too large to convert to a float | `reason` |
| `Error::PatternLength` | A [list pattern](~gcsl2/language/bindings) given a list of the wrong length | `wanted`, `atLeast`, `length` |
| `Error::DuplicateKey` | An object given two fields with one computed key | `key` |
| `Error::WrongThis` | A method found while the program runs, given a value of another type | `method`, `expected` |
| `Error::DependsOnItself` | A value whose computation needs itself | None |
| `Error::EqualityLoop` | Comparing two values by their [`equalBy()`](~gcsl2/language/traits-and-methods#the-language-s-behaviors), which led back to a value of their own type | `name` |
| `Error::Assertion` | A false [`assert`](~gcsl2/language/assertions-and-guards) | `condition`, `parts`, `detail`, `report` |
| `Error::Message` | `throw "text"` | Its payload is the text |

## `throw`

`throw` throws an error. It is an expression of type `Never`, so it can
stand wherever a value is expected:

```gcsl
fn port(config: { port: Int? }): Int { config.port ?? throw "no port set" }

port({ port = 8080 })    # 8080
```

`throw "text"` is short for `throw Error::Message{ "text" }`. Any other
value thrown must be a member of `Error`.

`from` records the error that caused this one. A failure that nothing
catches shows its causes after it:

```gcsl
fn load(path: String): Int { throw Error::NotFound{ path = path } }

fn config(): Int {
    try load("a.conf") catch err { else => throw "could not load the config" from err }
}
```

Throwing is not an effect. Unordered code can throw and catch.

## `try` and `catch`

`try` takes any expression, including a block, and gives its value, or what
its `catch` gives if it fails:

```gcsl
fn parse(text: String): Int {
    if text == "" { throw "nothing to parse" }
    1
}

port = try parse("") catch 80    # 80
```

`catch` followed by an expression handles every error the `try` can throw,
and gives the expression's value.

`catch` followed by a name and braces takes `match` arms on the error. The
name is the error, narrowed in each arm. The arms must cover every error the
`try` can throw; `else` covers the rest, and `else => throw err` passes it
on:

```gcsl
let xs: List<Int> = [1, 2]

fn pick(i: Int, d: Int): Int {
    try xs[i] // d catch err {
        Error::DivisionByZero => 0
        Error::IndexOutOfRange => -1
    }
}

[pick(0, 1), pick(0, 0), pick(5, 1)]    # [1, 0, -1]
```

Throwing a caught error again keeps the trace it was first thrown with, so
the report of a failure that nothing catches still points at where it
began.

A `try` with no `catch` gives its value or the error, as a union. Its type
is the value's type and the errors it can throw:

```gcsl
fn half(n: Int): Int {
    if n % 2 != 0 { throw "odd" }
    n // 2
}

[try half(4), try half(3)]    # [2, Error::Message{ "odd" }]
```

### Writing them

Both sides extend as far as they can: `try a + b catch c + d` is
`try (a + b) catch (c + d)`. A line that starts with `catch` continues the
`try` above it. After `catch`, a name and a `{` on the same line always
start the arms; to give a typed value or a call with a trailing block
there, put it in parentheses.

### Scope

A `try` has a scope of its own, and declares nothing in the block around
it. It can read the bindings around it, but can't change them, since a
`try` that failed part of the way through would leave a change half made.
Give the `try`'s value to the binding instead:

```gcsl
let xs: List<Int> = [1, 2]
mut total = 0
total := try total + xs[5] catch total
```

For the same reason, `return`, `break`, and `continue` can't leave a `try`
or a `catch`.

## The errors code can throw

The checker works out which errors each definition, lambda, and `try` can
throw, so that a `catch` knows what it must handle:

- An operation that can fail, such as an index or a division, can throw its
  member, unless it can't fail: dividing by a constant other than zero
  can't.
- A call throws what its callee throws, and what any callable given to it
  throws, if the callee calls it.
- A `try` throws what its `catch` throws, and nothing its body throws,
  which the `catch` handles.
- Reading a binding throws nothing: the binding's own value can throw
  where it is written. See [Failure and
  Laziness](~gcsl2/language/failure-and-laziness).

So the arms of this `catch` need no `else`, because the checker knows what
`apply` can throw when it is given this lambda:

```gcsl
fn apply(f: (Int): Int, x: Int): Int { f(x) }

try apply(n => n // 0, 1) catch err { Error::DivisionByZero => 0 }    # 0
```

If a function returns a lambda that calls an `escaping` parameter, the
callback can fail when the lambda runs. Here `later` stores the callback
and the checker infers what the returned lambda can throw.

```gcsl
fn later(escaping f: (): Int) { () => f() }

let read = later(() => 1 // 0)
try read() catch err { Error::DivisionByZero => 0 }    # 0
```

Where the checker can't know, the errors are `Error`, meaning any member,
and a `catch` with arms needs an `else`. That is the case for a callable
whose type doesn't say what it throws, other than a callable parameter.

A call of a trait's method through the trait, or through a type parameter
bounded by it, throws what the methods of the trait's `impl`s can throw,
since every `impl` is known before the program runs. A method that the
trait declares with a `throws` throws what it says:

```gcsl
type Shape = trait { fn area(): Int }
type Square = distinct Int
impl Shape for Square { fn area(): Int { (this: Int) * (this: Int) } }
fn area(s: Shape): Int throws Never { s.area() }

area(Square{ 3 })    # 9
```

A local that nothing uses never runs, but its errors still count.

### Warnings

The checker warns about a `try` around code that can't fail, and about a
`catch` arm for an error that can't happen:

```text
warning: this error cannot happen here
  ╭▸ input.gcsl:1:52
  │
1 │ try 1 // 0 catch err { Error::DivisionByZero => 0; Error::IndexOutOfRange => 1 }
  ╰╴                                                   ━━━━━━━━━━━━━━━━━━━━━━ nothing in the `try` can throw `Error::IndexOutOfRange`
```

### Members that meet

A member that is created by throwing it, rather than declared, is its name
and its fields. Two of one name that reach the same `try`, or the same
definition's errors, must have fields of the same names; the type of each
field is the union of theirs. Different field names are an error that
points at both `throw`s.

### `throws`

A definition can say what it throws, after its result. The claim is
checked: what the body can throw must fit it. It is never required,
including for a definition that calls itself:

```gcsl
fn ratio(a: Int, b: Int): Float throws Error::DivisionByZero { a / b }

try ratio(1, 0) catch err { Error::DivisionByZero => 0.0 }    # 0.0
```

### Callable types

A callable type can say what a call of it throws: `(Int): Int throws
Error::Parse`. A callable fits such a type only if it throws no more than
that. A callable type that doesn't say accepts a callable that throws
anything. A call of a callable parameter whose type doesn't say throws what
its argument throws; a call of any other callable whose type doesn't say
can throw anything.

## Cleanup with `defer`

`defer expression` registers an expression to run when the enclosing
block finishes. Register cleanup immediately after acquiring a resource.
If that operation fails, the program never reaches the registration.

```gcsl
import Dir from "fs"

fn work() -> {} {
    let scratch = Dir.makeTemp()
    defer scratch.remove(recursive = true)
    print("Working in {scratch}")
}
```

[Cleanup](~gcsl2/language/functions#cleanup-with-defer) runs in reverse
order, including on `return`, `break`, `continue`, a thrown error, or
an abort.

Ordered reads finish before cleanup. Returning an object or a list
leaves its fields or items lazy. A function that captures a handle
doesn't keep it open. Calling that function after cleanup can fail
because the handle is closed.

Every registered cleanup gets a turn. If the block failed, that failure
stays primary. Otherwise the first cleanup failure is primary. An abort
takes precedence over a catchable error. When a failure reaches the
host, the diagnostic includes any other failures during cleanup.

## Aborts

Use `abort` when the program cannot sensibly go on. It stops the
evaluation and takes the decision away from every caller. Throw an
ordinary failure so the caller can choose how to handle it.

```gcsl
abort "the configuration has no targets"
```

The reason can be a string or a member of `Error`. `gcsl2 run` reports
the reason and traces what needed the value. An abort only runs when
evaluation reaches it. It ends the branch with type `Never`, and as a
statement it acts as a [guard](~gcsl2/language/assertions-and-guards).

No `catch` can catch an abort. A callable that aborts can still declare
that it throws no errors. The runtime also aborts in these cases:

- An `Int` whose result would pass its [size
  limit](~gcsl2/language/numbers).
- Calls nested more than 100,000 deep, as a function that calls itself
  without end makes them.

A value that depends on itself is an ordinary error, and can be caught.

## A failure nothing catches

A failure that nothing catches ends the program. `gcsl2 run` reports it at
the `throw`, the `abort` or the operation that failed. For an error, the
report uses its `message()` method. Notes trace what needed the value that
failed, from the failure outward, and then the errors it was thrown from.
This program fails:

```gcsl
type Error::NotFound = { path: String }

impl Error for Error::NotFound {
    fn message(): String { "{this.path} was not found" }
}

fn load(path: String): Int { throw Error::NotFound{ path = path } }

fn config(): Int {
    try load("a.conf") catch err { else => throw "could not load the config" from err }
}

port = config()
```

The report looks like this:

```text
error: could not load the config
   ╭▸ input.gcsl:10:44
   │
10 │     try load("a.conf") catch err { else => throw "could not load the config" from err }
   │                                            ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ this was thrown, and nothing caught it
   ╰╴
note: in this call
   ╭▸ input.gcsl:13:8
   │
13 │ port = config()
   ╰╴       ────────
note: it was thrown from this error: a.conf was not found
   ╭▸ input.gcsl:7:30
   │
 7 │ fn load(path: String): Int { throw Error::NotFound{ path = path } }
   ╰╴                             ────────────────────────────────────
```

The trace is the chain of what needed the failed value, not a list of
calls in progress, because values are computed when they are needed: see
[Failure and Laziness](~gcsl2/language/failure-and-laziness). Each step is
a use of a value, "needed by this", or a call, "in this call".

## Where library failures are reported

When a library throws or aborts, the diagnostic points at the call
closest to the failure in your code. For example, in
`print(Int.parse("zz"))`, it points at `Int.parse("zz")` and says that
`Int.parse` threw the error. The trace shows the steps in your code
that needed the result. If a callback in your code throws, the diagnostic
points at its `throw`.

This holds for a value that the library makes lazily, too, which fails
only when something reads it, after the call that made it has returned.
In `print([1, "a"].sort())`, `sort` gives a list whose items are put in
order as they are read, and `print` reads them. The diagnostic points at
`[1, "a"].sort()`, the call in your code where the failure arose, and not
at `print`, which only needed the list.

Run `gcsl2 run --library-trace script.gcsls` to see the library's source
locations and its trace steps while debugging the library. A library
supplied by the host is treated as part of the caller's code.
An embedding host can show the same trace with
`Options::with_library_trace()`.
