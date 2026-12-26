---
title: Functions
type: reference
description: How GCSL 2 defines functions with fn, passes arguments by
  position and by name, gives results and returns early, writes lambdas and
  trailing blocks, takes types as parameters in generic functions, and keeps
  calls lazy.
related:
  - gcsl2/language/bindings
  - gcsl2/language/types
  - gcsl2/language/when-values-are-computed
---

A function is code that runs when it is called, with the values it is
given. `fn` defines one, and a lambda is one written where it is used.

## Defining a function

`fn` names a function, lists its parameters in parentheses, and gives its
body in braces:

```gcsl
fn area(width: Int, height: Int) { width * height }
area(3, 4)    # 12
```

A body is a block, so it gives what a block gives: an object of its fields
if it declares any, otherwise its last expression, otherwise `{}`. See
[Objects](~gcsl2/language/objects).

```gcsl
fn size(scale: Int) {
    width = 3 * scale
    height = 4 * scale
}
size(2)    # { width = 6; height = 8 }
```

A function can be used anywhere in its block, before or after it is
declared:

```gcsl
let total = double(21)
fn double(x: Int) { x * 2 }
total    # 42
```

A definition in a block that declares fields is a field of the block's
object too. A block whose only declarations are definitions gives its last
expression, so a file of helper functions and a final expression gives
that expression's value.

## What a function can read

A function reads the bindings declared above it, with the values they
have where the function is declared. Changing a binding afterward doesn't
change what the function sees:

```gcsl
let mut count = 1
fn current() { count }
count := 2
[current(), count]    # [1, 2]
```

A function used before its declaration is checked at that first use. It
can only read bindings declared above that use, and they must have the same
values at the use as at the declaration. Otherwise the checker reports it,
and suggests declaring the function earlier.

A function can't change a binding from outside it. Its body runs when it is
called, not where it is written.

## Parameters

Each parameter has a name and a type. A parameter with a default can leave
its type out, which the default then gives:

```gcsl
fn greet(name: String, greeting = "Hello") { "{greeting}, {name}" }
greet("Ada")    # "Hello, Ada"
```

Arguments are given by position or by name:

- A parameter without a default can be given either way.
- The first parameter can be given either way, even with a default.
- A later parameter with a default can only be given by name.
- Arguments given by name come after those given by position.

```gcsl
fn box(width: Int, height: Int, depth = 1) { width * height * depth }
[box(2, 3), box(height = 3, width = 2), box(2, 3, depth = 4)]    # [6, 6, 24]
```

```gcsl
fn width(count: Int = 2): Int { count }
[width(), width(3), width(count = 4)]    # [2, 3, 4]
```

A default is computed each time it is needed, and can read the parameters
before it: `fn f(a: Int, b = a * 2)`.

`...rest: T` collects the arguments left, as a `List<T>`. `...xs` in a call
gives each item of a list as an argument:

```gcsl
fn sum(...numbers: Int) {
    let mut total = 0
    for n in numbers { total += n }
    total
}
[sum(), sum(1, 2, 3), sum(1, ...[2, 3])]    # [0, 6, 6]
```

A list whose length is known before the program runs, such as a list
literal, can give arguments to ordinary parameters. One whose length isn't
known can only give the arguments a rest parameter takes.

An argument becomes exactly its parameter's type: an integer given for a
`Float` becomes a float, and an object given for a type with fewer fields
loses the others. See [Types](~gcsl2/language/types#object-types). An
object written out in the call with a field its parameter's type lacks is
reported as a likely typo.

## Results

A function's result type is worked out from its body. It can also be
written after the parameters, and the result then becomes exactly that
type:

```gcsl
fn origin(): { x: Float; y: Float } { { x = 0; y = 0; label = "origin" } }
origin()    # { x = 0.0; y = 0.0 }
```

`return` leaves a function early with a value, or with `{}` if it gives
none. Every `return` and the body's own value make up the result, whose
type is the union of theirs if it isn't written:

```gcsl
fn sign(x: Int) {
    if x < 0 { return -1 }
    if x == 0 { return 0 }
    1
}
[sign(-5), sign(0), sign(9)]    # [-1, 0, 1]
```

`return` is a statement: it stands on its own in a body, in a loop's body,
or in a branch of an `if` or a `match` that does. In a loop, it leaves the
loop and the function, so the loop must itself be a statement:

```gcsl
fn first-negative(numbers: List<Int>) {
    for n in numbers {
        if n < 0 { return n }
    }
    none
}
first-negative([3, -1, -7])    # -1
```

A function that calls itself, or calls another function that calls it,
needs its result type written:

```gcsl
fn factorial(n: Int): Int { if n <= 1 { 1 } else { n * factorial(n - 1) } }
factorial(10)    # 3628800
```

Calls can nest 100,000 deep. A function that calls itself without end
stops there with an abort, which no `catch` can catch.

The errors a function can throw are worked out from its body, and can be
written after its result, as a claim the checker checks:

```gcsl
fn ratio(a: Int, b: Int): Float throws Error::DivisionByZero { a / b }
try ratio(1, 0) catch err { Error::DivisionByZero => 0.0 }    # 0.0
```

A call throws what its function throws, and what any callable given to it
throws. See [Errors](~gcsl2/language/errors#the-errors-code-can-throw).

## Unordered and ordered functions

A function is unordered unless it is declared with `->` in place of `:`:
`fn log(text: String) -> { … }` is ordered.

When unordered code runs, and whether it runs at all, cannot be observed,
so it runs when its result is first needed. Ordered code must happen in
sequence, so it runs where evaluation reaches it, in program order, and
always.

An unordered function can't do anything ordered. Calling an ordered
function, or an ordered [extern function](~gcsl2/language/extern-declarations),
from one is an error, and the fix declares it with `->`:

```text
error: this is ordered, but `log` is not declared ordered
  ╭▸ input:2:16
  │
2 │ fn log(): {} { write("a") }
  │    ┬──         ━━━━━━━━━━
  │    │
  │    `log` is declared here, with no `->`
```

A call is ordered if anything it runs can be: the function it calls, and
any function given to a parameter that the call runs in place. A function
given to an `escaping` parameter is stored, not run by the call, so it
doesn't make the call ordered; a function that calls its own `escaping`
parameter of an ordered type must be declared with `->`. A lambda is
ordered if its body is, and its type says so. A file's top level can be
ordered without a marker.

### How ordered code runs

Each ordered call runs where it is written, in the order written, whether
or not anything uses its result. In this function, `step("a")` runs, and
fails, before `step("b")` is reached, though nothing uses either result:

```gcsl
fn step(name: String) -> Int { throw "{name} failed" }

fn both() -> Int {
    let _first = step("a")
    let _second = step("b")
    1
}
```

- **Statements, `let`s, and fields** that are ordered run in the order
  written. An ordered statement isn't reported as unused, since it runs.
- **An ordered call inside a larger expression** runs before the
  expression it is in: the arguments of `f(step("a"), step("b"))` run in
  order, before the call, whether or not `f` uses them. So do ordered
  operands, list items, fields of an object, and parts of a string.
- **An `if`, `match`, loop, or `try` with ordered code in it** runs where
  it is written. Only the branch or arm chosen runs its ordered code, and a
  loop runs it once for each iteration, in turn.
- **The right of `and`, `or`, and `??`** runs its ordered code only if it
  is needed, and so does a default, only when no argument is given.
- **A function given to a call-only parameter** runs where the function
  it is given to calls it. A parameter whose type is ordered, such as
  `f: (Int) -> {}`, can be given an ordered function, so each call of it
  runs where it is written too.
- **Guards and ordered statements** run in one sequence, in the order
  written. A failed [guard](~gcsl2/language/assertions-and-guards#guards)
  stops the ordered code after it.
- **A file's top-level effects** run at most once, before those of any
  file that mentions it. See
  [Modules](~gcsl2/language/modules#when-a-file-runs).

The code inside a lambda isn't run where the lambda is written, but where
it is called. `typeof` never runs its operand.

### Independent work with parallel

Use `parallel { … }` when several operations can run together. Suppose
your host provides `fetch` to read a file from a server. The two fetches
can overlap. The call to `print` after the block waits for both.

```gcsl
extern fn fetch(path: String) -> String
let files = parallel {
    manifest = fetch("package.toml")
    notes = fetch("README.md")
}
print(files.manifest)
```

Each branch gives a named result, such as `notes = fetch("README.md")`,
or calls a function for its effect, such as `print("loading")`. A call
without a name contributes no field. The results form one object with
the fields in source order, whichever branch finishes first.

The evaluator runs each branch until it finishes or has to wait. If
the host returns a pending result for the first fetch, the second fetch
can start while the first is in flight. A host that blocks until each
fetch finishes will run the two fetches in sequence.

The block is ordered. Inside a function, declare the function with `->`.
The order of calls within one branch still matters, but you can't rely
on the order between branches. A branch can read outer bindings and use
local variables of its own. It can't change outer bindings, read another
branch's result, or use `return`, `break`, or `continue` to leave the
block. If one result depends on another, use it after the block.

When a branch gives an object, its fields can still be lazy. The block
waits for the object, even if you never read its fields. If a branch
fails, the other unfinished branches are canceled. Each branch still
runs its registered cleanup. Cancellation can't undo effects that have
already happened.

### Cleanup with defer

`defer` registers work for the end of the enclosing scope. The code below
prints `working`, then `second`, then `first`.

```gcsl
fn work() -> {} {
    defer print("first")
    defer print("second")
    print("working")
}
work()
```

Only statements you reach register cleanup. Each iteration of a loop
has its own scope. Cleanup runs when you leave that scope, including
when you leave early or an operation fails. An expression after `defer`
can't change a binding declared outside it.

## Functions as values

A function is a value: it can be held in a binding, put in a list or an
object, and given as an argument. A callable type describes one:

- `(Int, Int): Int` is an unordered function of two integers giving an
  integer;
- `(Int) -> Int` is a function that can be ordered. An unordered function
  fits it too.

```gcsl
fn twice(f: (Int): Int, x: Int) { f(f(x)) }
fn increment(x: Int) { x + 1 }
twice(increment, 5)    # 7
```

A function value holds the values of the bindings its body reads, as they
were when it was made.

Arguments still convert to the types the function takes. This includes
types supplied to a generic function. Here the caller can give `read`
an integer. When `identity<Float>` reads it, it gets a float.

```gcsl
fn identity<T>(x: T): T { x }
let read: (Int): Float = identity<Float>
read(3)    # 3.0
```

Passing a function around leaves its result unchanged. If `count`
returns an `Int`, it can't be given directly to a parameter of type
`(): Float`. A lambda written there can convert the integer when it
returns, as a function with a written result type can.

```gcsl
fn count(): Int { 3 }
fn half(read: (): Float) { read() / 2.0 }
half(() => count())    # 1.5
```

## Lambdas

A lambda is a function written where it is used, without a name:
`x => x * 2`, or `(total, x) => total + x` for several parameters. Its body
is an expression, a block, or an assignment to a name, which acts as a
block that holds only the assignment:

```gcsl
fn twice(f: (Int): Int, x: Int) { f(f(x)) }
twice(x => x * 10, 1)    # 100
```

A lambda's parameter types and result are worked out. A parameter takes
its type from where the lambda is given, otherwise from its first use:

```gcsl
let join = (a, b) => a + ", " + b
join("x", "y")    # "x, y"
```

`a` is first used with a string, so it is a `String`, and so is `b`. A
parameter can also be given a type: `(a: String, b: String) => a + b`.

### Lambdas checked at each call

If neither where a lambda is given nor its first use decides a parameter's
type, the lambda is checked at each call, with the types of that call's
arguments. `+` works on numbers, strings and lists, so in `add` the first
use doesn't decide what `a` and `b` are:

```gcsl
let add = (a, b) => a + b
[add(1, 2), add("a", "b")]    # [3, "ab"]
```

A call whose arguments the body can't take, such as `add(1, "b")`, is an
error at the call, which shows where in the body the types don't fit. The
lambda is also checked once where it is written, so the mistakes that
don't depend on those parameters are reported even if it is never called.

Such a lambda is a value like any other. It can be held in a binding or an
object, returned, and given to another lambda, and wherever it ends up, it
is checked at each call. Diagnostics show its type as `(a, b) => …`. Given
where a callable type is written, it takes that type's parameters:

```gcsl
let add = (a, b) => a + b
fn apply(f: (String, String): String) { f("x", "y") }
apply(add)    # "xy"
```

It can't be given where any value can be, such as to `Any`: what receives
it couldn't call it. Nor can it be one of several lambdas that a value
might be, since a call must know which one to check.

A lambda is checked once for each set of argument types it is called with,
however many calls give them. It can be called with at most 32 different
sets, and at most 16 such checks can be nested one inside another. Past
either limit, or for a lambda given to itself, write its parameters'
types.

## Trailing blocks

A block after a call's parentheses gives the call's last parameter without
a default. If that parameter is a callable, the block is a lambda's body,
and it can declare parameters the way a lambda does:

```gcsl
fn each(items: List<Int>, body: (Int): Int) { for item in items { body(item) } }
each([1, 2, 3]) { x => x * 10 }    # [10, 20, 30]
```

A block after a call's parentheses must start on the same line. A block
after the condition of an `if` or a loop is always its body, so
`if ready(x) { … }` calls `ready(x)` and runs the block if it is `true`.

## Callable parameters

A parameter whose type is a callable is call-only, unless it is declared
`escaping`. A call-only parameter can only be called, or given to another
call-only parameter. It can't be stored, returned, or given to an
`escaping` parameter.

Giving the callable type a name keeps the same rules. Here `run` can
call its argument, and `keep` can return it for a later call.

```gcsl
type Action = (): Int
fn run(body: Action): Int { body() }
fn keep(escaping body: Action): Action { body }
let saved = keep(() => 7)
run(saved)    # 7
```

A function that takes `Any` can't stand in for `run`. It could store the
callback, and its caller couldn't rely on changes made in place. A
generic parameter written as `T` takes an ordinary value even when the
caller gives `Action` for `T`.

In exchange, a lambda given to a call-only parameter runs in place: it can
change the bindings of the code that gives it.

```gcsl
fn each(items: List<Int>, body: (Int): {}) { for item in items { body(item) } }
let mut total = 0
each([1, 2, 3]) { x => total += x }
each([4, 5], x => total += x)
total    # 15
```

The calls stay lazy: they run when something reads a binding they change.
A binding changed this way has, after the call, the union of the types the
calls can give it, widened, as a binding a loop changes has. See
[Loops](~gcsl2/language/loops).

A lambda that can be stored, such as one given to an `escaping` parameter
or held in a binding, can't change the bindings around it:

```gcsl
fn remember(escaping action: (): Int) { action }
let later = remember(() => 42)
later()    # 42
```

A lambda given where a callable that gives `{}` is expected gives `{}`,
whatever its last expression is, as `body` above does.

### Callables that take callables

A callable type marks a parameter `escaping` as a definition does:
`(escaping (Int): Int): Int` takes a callable that it can store. Without
`escaping`, the parameter is call-only.

A call-only parameter can take a callable itself, and the callable it is
given runs in place too. A lambda given for such a parameter gets a
call-only parameter, so it can only call it:

```gcsl
fn apply(g: ((Int): Int): Int) {
    let mut calls = 0
    let result = g(x => { calls += 1; x * 10 })
    [result, calls]
}
let mut seen = 0
let r = apply(f => { seen += 1; f(1) + f(2) })
[r, seen]    # [[30, 2], 1]
```

Each lambda changes the bindings of the code that gives it: the one given
to `apply` changes `seen`, and the one `apply` gives `g` changes `calls`.

### Thunk parameters

`Thunk<R>` is a callable that takes no arguments and gives an `R`. It
means `(): R`, so the code it runs is unordered. An argument given to a
parameter of type `Thunk<R>` isn't computed where it is written. It is
wrapped as the body of a callable, which runs it each time it is called:

```gcsl
fn twice(body: Thunk<Int>): Int { body() + body() }
twice(3 * 4)    # 24

fn never(_body: Thunk<Int>): Int { 0 }
never(1 // 0)    # 0: the division never runs
```

So a failure in the argument happens where the thunk is called, and a
`try` there catches it:

```gcsl
fn safe(escaping body: Thunk<Int>): Int { try body() catch 0 }
[safe(1 // 0), safe(6 // 2)]    # [0, 3]
```

An argument that is a thunk already, a callable that takes no arguments,
is given as it is, not wrapped again. So a thunk can be passed on:

```gcsl
fn run(body: Thunk<Int>): Int { body() }
fn sum(body: Thunk<Int>): Int { run(body) + run(body) }
sum(4)    # 8
```

A lambda is never wrapped, and a trailing block fills a `Thunk` parameter
as it fills any callable one: `run() { 2 * 3 }` gives `6`.

A `return` inside a wrapped argument is an error: it would leave the
thunk, not the function it is written in, and the argument doesn't look
like a function. A `return` inside a lambda in the argument leaves that
lambda, as usual.

A `Thunk` parameter is call-only unless it is declared `escaping`, as any
callable parameter is. Since `Thunk<R>` is unordered, an ordered argument,
such as `print(1)`, is an error; a parameter that takes ordered code is
written `() -> R`.

Use `inspect.explain` to run a thunk and see the expression and values
behind its result. The type `Callable` lets you inspect a function
without knowing the types of its arguments. See
[Inspecting GCSL Values](~gcsl2/language/inspection).

## Generic functions

A function can take types as well as values. Its type parameters go in
angle brackets after its name, and each call gives them types, worked out
from the arguments. A generic function gives back what it was given, with
every field and literal type it had:

```gcsl
fn ensure-jobs<T: { jobs: Int }>(package: T): T { package }
let zlib = ensure-jobs({ name = "zlib"; jobs = 4 })
zlib.name    # "zlib"
```

The same function written with `{ jobs: Int }` in place of `T` would
give back an object with only `jobs`, since an argument becomes exactly
its parameter's type.

An integer becomes a float wherever the bound requires a `Float`, even
inside a list or an object. The call keeps the other fields and the
length of a tuple.

```gcsl
fn samples<T: List<{ n: Float }>>(xs: T): T { xs }
let readings = samples([{ n = 3; unit = "ms" }])
[readings[0].n, readings[0].unit]    # [3.0, "ms"]
```

A type parameter can have a [bound](~gcsl2/language/declaring-types#types-that-take-types),
written after a `:`. Each call's type
for it must fit inside the bound, and the body can use a value of the
parameter only as the bound allows. Without a bound, a parameter takes any
type, and the body can only hold and pass on its values:

```text
error: `+` works on numbers, strings and lists, not `T`
  ╭▸ input.gcsl:1:17
  │
1 │ fn f<T>(x: T) { x + 1 }
  ╰╴                ━ this is a `T`
```

The body is checked once, against the bounds, rather than for each call,
so a mistake in it is reported once, and a call never fails because of
what its body does with the types it was given.

A call can write the types instead, in angle brackets before its
arguments: `id<Int>(2)`. A type that is worked out is the union of what
the arguments give it, so `pair(1, "a")`, for
`fn pair<T>(a: T, b: T): List<T>`, gives a `List<1 | "a">`.

A result type can spread a type parameter, to give back what it was given
with fields added or replaced:

```gcsl
fn mark-built<T>(package: T): { ...T; built: Bool } { { ...package; built = true } }
mark-built({ name = "zlib"; jobs = 4 })    # { name = "zlib"; jobs = 4; built = true }
```

A spread type parameter takes only objects. An object made in the body
isn't the type parameter itself, even if it spreads a value of it, so a
function that adds a field must say so in its result type, as `mark-built`
does.

A generic function can only be called, or given its types: `id` alone
isn't a value, but `id<Int>` is. A type parameter isn't a value either,
and a value can't be tested against one with `is`, because the types a
call gives aren't kept while the program runs. This also rules out a
test such as `x is Type<T>` that needs the type given for `T` to decide
the answer.

## Calls are lazy

A call runs when its result is first needed, and computes only the
arguments its body needs:

```gcsl
fn first(a: Int, _b: Int) { a }
first(1, 1 // 0)    # 1: the second argument is never computed
```

The same holds inside the function: the fields of an object it gives are
computed only when something reads them. See
[When Values Are Computed](~gcsl2/language/when-values-are-computed).
