---
title: Traits and Methods
type: concept
description: How GCSL 2 gives types methods with impl blocks, how a trait
  describes behavior with required and default methods, which impl a value
  takes its methods from, how a trait is used as a type and a bound, how a
  trait takes type parameters, how a default impl gives way, and how an enum
  is bounded by a trait.
related:
  - gcsl2/language/declaring-types
  - gcsl2/language/enums
  - gcsl2/language/the-prelude
---

A method is a function called on a value, with a dot: `version.major()`. An
`impl` block gives a type methods, and a trait describes behavior that many
types can share, such as being shown as text. If you have used Rust, both
will be familiar. In GCSL 2, an `impl` can be written for any type,
including an object type or a union, and applies to every value of it.

```gcsl
type Version = distinct String

impl Version {
    fn text(): String { "{this}" }
    fn isRelease(): Bool { not ("-" in this.text()) }
}

let version = Version{ "1.3-beta" }
[version.text(), version.isRelease()]    # ["1.3-beta", false]
```

## Methods

`impl Type { … }` holds definitions, written as functions are. Each is a
method of the type: it's called on a value of the type, which its body
names `this`. A method is checked once, where it's first used, and its
parameters and result follow the same rules as a function's.

A method read without being called stays bound to its value, so it can be
stored and called later:

```gcsl
impl Int { fn twice(): Int { this * 2 } }
let double = 21.twice
double()    # 42
```

### Static functions

A `static fn` in an `impl` block belongs to the type, and isn't called on a
value. Call it on the type's name. It has no `this`:

```gcsl
type Version = distinct String

impl Version {
    static fn parse(text: String): Version { Version{ text } }
}

Version.parse("1.3")    # Version{ "1.3" }
```

A type's static functions and the methods its values have share one set
of names, since both are reached through the type. A `static fn` named as
one of its values' methods, from any `impl` that applies to them, is an
error.

### Calling a method through its type

Any method can be called through its type, with the value first. The
method is the one a value of the named type finds, and the value is given
that type as an argument is given its parameter's. So a `Version` given to
`String.len` is a plain string, and an integer given to `Float.abs` becomes
a float:

```gcsl
type Version = distinct String
impl Version { fn major(): Int { 1 } }

let version = Version{ "1.2" }
[Version.major(version), String.len(version), Float.abs(-3)]    # [1, 3, 3.0]
```

Without a call, `Type.method` is a function that takes the value first:

```gcsl
type Version = distinct String
impl Version { fn major(): Int { 1 } }

fn apply(f: (Version): Int, version: Version): Int { f(version) }
apply(Version.major, Version{ "1.2" })    # 1
```

Such a function takes every argument, including those the method gives
defaults to. It keeps rest parameters and call-only parameters. Reading
an ordered method does nothing ordered. Calling it runs it in order.

```gcsl
impl Int { fn apply(f: (Int): Int): Int { f(this) } }
let apply = Int.apply
let mut total = 3
let result = apply(2, n => { total += n; total })
[result, total]    # [5, 5]
```

When several methods have the same name and their arguments choose
between them, write the call directly so the checker can choose.

A generic type can be named without its type arguments, which come from
the value: `List.len([1, 2])` is `2`. Through a trait, the method is the
one the value's own type implements, so `Comparable.compare(1, 2)` is
`-1`, and the second argument must be of the first's type. Read without a
call, a trait's method that takes `This` is an error, since the method is
found while the program runs.

This is how to call a method that a field hides: see
[Objects](~gcsl2/language/objects#methods-and-fields).

### Type parameters

Type parameters go after `impl`, and can be used in the type and the
methods:

```gcsl
impl<T> List<T> {
    fn second(): T { this[1] }
}

["zlib", "curl"].second()    # "curl"
```

## Traits

A trait is a type whose members are definitions, written with `fn`. A type
that implements the trait has a method for each member. A member written
without a body is required: every implementation must give it. A member
with a body is a default method, which a type gets without writing it:

```gcsl
type Ordered = trait {
    fn compare(other: This): Int
    fn max(other: This): This { if this.compare(other) > 0 { this } else { other } }
}
```

A member's parameters and result must have their types written, since a
trait describes what its implementations accept and give.

In a trait, what follows `->` is always the result's type, wherever it is
on the line. So `fn write(text: String) -> {}` is a required member that
gives `{}`, not a default method with an empty body. An ordered default
method writes its result's type before its body:

```gcsl
type Log = trait {
    fn write(text: String) -> {}
    fn twice(text: String) -> {} { this.write(text); this.write(text) }
}
```

`This` is the type of the value a method is called on. In `Ordered`,
`compare` takes another value of the same type. A default method is
checked once, for every type that could implement the trait, so it can use
only what the trait offers: here, `max` calls `compare`.

## Implementing a trait

`impl Trait for Type { … }` implements a trait for a type. It gives each
member the trait requires, and can give its own version of a default
method:

```gcsl
type Ordered = trait {
    fn compare(other: This): Int
    fn max(other: This): This { if this.compare(other) > 0 { this } else { other } }
}

impl Ordered for Int {
    fn compare(other: This): Int {
        if this < other { -1 } else if this > other { 1 } else { 0 }
    }
}

[3.compare(5), 3.max(5)]    # [-1, 5]
```

An `impl` of a trait holds only the trait's members. Other methods go in an
`impl` of their own. An `impl` that lacks a required member is an error,
with a fix that adds it:

```text
error: this `impl` of `Ordered` lacks `compare`
  ╭▸ input.gcsl:5:1
  │
5 │ impl Ordered for String { }
  │ ━━━━━━━━━━━━━━━━━━━━━━━
  │
  ╰ note: `Ordered` has no default for it, so every `impl` must give it
help: add it
  ╭╴
5 ± impl Ordered for String {
6 +     fn compare(other: This): Int {
7 +     }
  ╰╴
```

A method's type must fit the member's: it takes what the member takes, and
gives what the member gives. Its parameters can be named differently, as
in `_other` for one it doesn't use.

## What an impl applies to

An `impl` applies to every value whose type fits inside the type it's
written for. That type can be any type, such as every object, or any object
with certain fields:

```gcsl
impl { width: Float; height: Float } {
    fn area(): Float { this.width * this.height }
}

{ width = 2.0; height = 3.0; name = "panel" }.area()    # 6.0
```

The field can also have a literal key. Two implementations of the same
trait can apply to `{ [1]: Int }` and `{ [1]: String }` because the value at
key `1` cannot be both. Changing the second key to `2` would let an object
such as `{ [1] = 3; [2] = "ok" }` match both implementations.

How the type is spelled doesn't matter. An alias names the same values as
its type, so an `impl` for an alias of `String` gives every string its
methods. To give methods to some strings only, make the type
[distinct](~gcsl2/language/declaring-types#distinct-types).

When several `impl` blocks give a value a method of one name, the most
specific wins: the one whose type fits inside the others'. A distinct
type's own method beats one written for every object with its fields:

```gcsl
type Rectangle = distinct { width: Float; height: Float }

impl { width: Float; height: Float } { fn area(): Float { this.width * this.height } }
impl Rectangle { fn area(): Float { 0.0 } }

[{ width = 2.0; height = 3.0 }.area(), Rectangle{ width = 2.0; height = 3.0 }.area()]    # [6.0, 0.0]
```

Two methods of one name whose types share values, neither inside the
other, are an error, since neither is more specific. Two `impl` blocks of
one trait whose types share values are an error too, unless one is for a
distinct type or an enum's member inside the other's type, which is then
the more specific.

The type of the value a method is called on decides which methods it has.
A `Version` given where a `String` is expected is a `String` there, and has
a string's methods.

### Where an impl is written

An `impl` is written at the top level of a file. Every `impl` of a program
is known before any of its code is checked.

### Where an impl is visible

An `impl` written in the directory where its type or its trait is declared
is found everywhere, and so is one in the directory of a type named in its
trait's arguments, such as `impl Scale<Duration, Duration> for Int` beside
`Duration`, and one in the [prelude](~gcsl2/language/the-prelude). Any other `impl` is an extension:
it adds methods to a type that isn't yours, as `impl Int { … }` does, and
is found only where its directory's names are. That is its own directory,
the directories below it, and files that import its directory. See
[Modules](~gcsl2/language/modules).

An extension that isn't in scope is named when its method is not found:

```text
error: `.` reads a field of an object, not of an `Int`
  ╭▸ elsewhere/d.gcsl:1:3
  │
1 │ 5.twice()
  │ ┬ ━━━━━
  │ │
  │ this is an `Int`
  │
  ╰ help: an `impl` in `ext` gives it a method `twice`, which is found only where that directory is in scope: import it
```

- A type's own method wins over an extension's of the same name, and the
  extension's is reported with a warning where it is declared.
- Two extensions in scope that give one type a method of one name are an
  error at the call.
- A value whose type is a trait, a type parameter, an enum or `Any` finds
  its method among every `impl`, when the program runs: it was given that
  type where an `impl` made it fit.

## A trait as a type

A trait is a type: the set of every value whose type implements it. A
function that takes a trait takes any such value, and the method a call
runs is found when the program runs, from the value's own type:

```gcsl
type Describe = trait { fn describe(): String }

impl Describe for Int { fn describe(): String { "the number {this}" } }
impl Describe for { name: String } { fn describe(): String { "the package {this.name}" } }

fn show(item: Describe): String { item.describe() }

[show(3), show({ name = "zlib" })]    # ["the number 3", "the package zlib"]
```

A type parameter can have a trait as its bound. The function then takes
any value whose type implements the trait, and gives back the caller's
exact type, with every field it had:

```gcsl
type Ordered = trait {
    fn compare(other: This): Int
    fn max(other: This): This { if this.compare(other) > 0 { this } else { other } }
}

impl Ordered for { width: Int; height: Int } {
    fn compare(other: This): Int { this.width * this.height - other.width * other.height }
}

fn biggest<T: Ordered>(a: T, b: T): T { a.max(b) }

biggest({ width = 2; height = 3; name = "small" }, { width = 3; height = 3; name = "big" })    # { width = 3; height = 3; name = "big" }
```

`is` tests whether a value's type implements a trait, for a value of any
type, including `Any`:

```gcsl
let value: Any = 3
if value is ToString { "{value}" } else { "something else" }    # "3"
```

A value narrowed this way keeps its type, so a method called on it is
the one its type has, chosen while the program runs, as for a parameter
of the trait's type:

```gcsl
type Version = distinct String
impl ToString for Version { fn toString(): String { "v{(this: String)}" } }

let value: Any = Version{ "1.2" }
if value is ToString { value.toString() } else { "something else" }    # "v1.2"
```

An `impl` can be written for a trait, and then applies to every type that
implements it:

```gcsl
type Describe = trait { fn describe(): String }

impl Describe for ToString { fn describe(): String { "the text {this}" } }

[3.describe(), true.describe()]    # ["the text 3", "the text true"]
```

### Methods that take `This`

When the method a call runs is found while the program runs, a parameter
of type `This` must be given a value of the type of the method found. A
type parameter can stand for a union, so `biggest(1, version)` could ask
`Int`'s `compare` to compare an integer with a `Version`. The call checks
the argument, and fails if it is of another type:

```text
error: `Ordered.max` was given a value of another type
   ╭▸ input.gcsl:12:41
   │
12 │ fn biggest<T: Ordered>(a: T, b: T): T { a.max(b) }
   │                                         ━━━━━━━━ this call found the method for `Int`, which takes another `Int`
   │
   ╰ note: a method that takes `This` takes a value of the type of the value it is called on
```

A parameter whose type holds `This`, such as `This?`, is checked the same
way. One that no check can tell, such as `List<This>`, whose items would
all have to be looked at, is an error at a call that needs the check.

## Traits with type parameters

A trait can take type parameters, as a type can. An `impl` gives them
arguments, and a member's types use them:

```gcsl
type Source<Item> = trait {
    fn first(): Item
    fn both(): [Item, Item] { [this.first(), this.first()] }
}

type Counter = distinct Int
type Pair<T> = distinct { a: T; b: T }

impl Source<Int> for Counter { fn first(): Int { this + 1 } }
impl<T> Source<T> for Pair<T> { fn first(): T { this.a } }

[Counter{ 1 }.both(), Pair<String>{ a = "x"; b = "y" }.both()]    # [[2, 2], ["x", "x"]]
```

A use of the trait names its arguments: `Source<Int>` is every value whose
type has an `impl` of `Source` that gives `Int`. A call infers a trait's
arguments from the `impl` that makes its argument's type implement it:

```gcsl
type Source<Item> = trait { fn first(): Item }
type Counter = distinct Int
impl Source<Int> for Counter { fn first(): Int { this + 1 } }

fn take<T>(source: Source<T>): T { source.first() }

take(Counter{ 4 }) * 2    # 10
```

An alias for a trait keeps its arguments. After
`type Reader<T> = Source<T>`, a method call on a `Reader<T>` has the same
result type as one on a `Source<T>`. This also holds when `Reader<T>`
bounds a type parameter.

### Given out and taken in

How a trait's members use a type parameter decides how its arguments fit.
`Source`'s members only give an `Item` out, so a `Source<Int>` is also a
`Source<Int | String>`: whatever it gives is an `Int`, which is an
`Int | String`. A parameter a member takes in works the other way round,
and one used both ways must match exactly:

```gcsl
type Source<Item> = trait { fn first(): Item }
type Counter = distinct Int
impl Source<Int> for Counter { fn first(): Int { this + 1 } }

fn show(source: Source<Int | String>): String { "{source.first()}" }

show(Counter{ 1 })    # "2"
```

An argument a trait only gives out is decided by the type: a type has one
`impl` of `Source`, and two that give it different `Item`s are an error. An
argument a member takes in is chosen by each use, so a type can have an
`impl` for each:

```gcsl
type Scale<Other, Result> = trait { fn scale(other: Other): Result }
type Duration = distinct Int

impl Scale<Int, Duration> for Duration { fn scale(other: Int): Duration { Duration{ this * other } } }
impl Scale<Duration, Int> for Duration { fn scale(other: Duration): Int { this * other } }

let d = Duration{ 3 }
[d.scale(2), d.scale(d)]    # [Duration{ 6 }, 9]
```

A call chooses among them by its argument. A `Duration` is also an `Int`,
so it fits both; the `impl` for the distinct type is the more specific,
and wins. An argument whose type spans several, such as `Int | Duration`,
is chosen while the program runs. Reading `d.scale` without calling it is
an error, since nothing chooses.

Each type parameter of an `impl` must be fixed by the type it's for, or by
an argument that a use chooses. `impl<T> Source<T> for Counter` is an
error: nothing says what `T` is.

An `impl` can use one parameter to bound another. For example, in
`impl<T, U: T> Source<T> for Duo<T, U>`, a `Source<Int>` accepts
`Duo<Int, Int>` and excludes `Duo<Int, String>`. The second type must fit
inside `Int` whichever parameter the `impl` declares first.

A union in a bound keeps each of its alternatives, even through an
alias. Suppose `type Scalar = Int | Bool` and
`impl<T: Scalar | String> Source<T> for Box<T>`. A `Source<Int | None>`
accepts `Box<Int>`. Of the types the `impl` allows, only `Int` fits the
requested result. A test against the trait held in a variable and
`inspect.implements` make the same choice.

An `impl` can also depend on another implementation of the same trait.
For example, `impl<T: Source<T>> Source<T> for Box<T>` gives
`Box<Int>` a `Source<Int>` implementation only if `Int` itself implements
`Source<Int>`. Implementing `Source<String>` for `Int` would not satisfy
that bound.

In a direct method call, GCSL 2 can infer an `impl`'s type parameters from
the arguments you pass. In `[1, 2].add(["x", true])`, the first list
gives `1 | 2` and the second gives `"x" | true`. The result has type
`List<1 | 2 | "x" | true>`. If you store `[1, 2].add` without calling it,
the second list's item type takes its bound, `Any`.

## Default impls

`default impl Trait for Type { … }` is an `impl` that gives way: an
ordinary `impl` of the trait wins wherever both apply. It gives a behavior
to many types at once, which a type can replace with its own:

```gcsl
type Describe = trait { fn describe(): String }

default impl Describe for Any { fn describe(): String { "a value" } }
impl Describe for Int { fn describe(): String { "the number {this}" } }

[3.describe(), "x".describe(), [1].describe()]    # ["the number 3", "a value", "a value"]
```

`default` is read this way only directly before `impl`; anywhere else it
is an ordinary name. Two default `impl`s
of one trait can share values only where an ordinary `impl` covers every
value both apply to. Otherwise a value would have two methods for each
member, neither more specific, and that is an error.

## The language's behaviors

The language's operators, comparisons, `in`, `[…]`, and `for` go through
traits in the [prelude](~gcsl2/language/the-prelude#the-language-s-behaviors),
so a type of your own can take part in them with an `impl`. The language's
own rules for numbers, strings, and booleans come first, and a type of its
own uses its payload's behavior unless it has an `impl` of its own.

An operator calls the method of its trait on the left operand, given the
right. The right operand's type chooses among several `impl`s:

```gcsl
type Duration = distinct Int

impl Multiply<Int, Duration> for Duration {
    fn multiply(other: Int): Duration { Duration{ (this: Int) * other } }
}
impl Multiply<Duration, Int> for Duration {
    fn multiply(other: Duration): Int { (this: Int) * other }
}

let d = Duration{ 3 }
[d * 2, d * d, Duration{ 2 } + 1]    # [Duration{ 6 }, 9, 3]
```

Inside an `impl`, `this * other` would call the same method again, without
end. `(this: Int)` gives the value its payload's type, whose arithmetic is
the language's. `Duration{ 2 } + 1` has no `Add` of its own, so it is `Int`
arithmetic.

A type is ordered by its `Comparable`, and compared for equality by its
`Equatable`, which says what its values are compared by:

```gcsl
type Version = distinct String

impl Comparable for Version {
    fn compare(other: Version): Int { (this: String).len() - (other: String).len() }
}
impl Equatable for Version {
    fn equalBy(): Any { (this: String).replace(".0", "") }
}

[Version{ "1.10" } > Version{ "1.2" }, Version{ "1.0" } == Version{ "1" }]    # [true, true]
```

`sort()`, `min()`, and `max()` use the same `compare` method. With this
implementation, `[Version{ "1.10" }, Version{ "1.2" }].min()` gives
`Version{ "1.2" }` because its string is shorter.

`equalBy()` gives a value, and two values are equal when theirs are, by
`==`, inside a list or an object too. `Equatable` is for a distinct type or
an enum's member, whose values carry their type while the program runs.

`for` iterates a type whose values `Iterable` gives items to. An
`Iterator` gives each item and the rest:

```gcsl
type Countdown = distinct Int

impl Iterator<Int> for Countdown {
    fn next(): [Int, Iterator<Int>]? {
        if (this: Int) <= 0 { none } else { [(this: Int), Countdown{ (this: Int) - 1 }] }
    }
}

let three = Countdown{ 3 }
[for n in three { n * 10 }, 2 in three, [...three]]    # [[30, 20, 10], true, [3, 2, 1]]
```

Every iterator is iterable, giving itself, and every iterable answers
`in`, by default `impl`s. An iterator can be endless, and a loop over it
stops at `break` or `return`. A type that holds its items in a list can
give them with `impl Iterable<Item>`, whose `iterate()` gives the list.

## Enums bounded by a trait

An [enum](~gcsl2/language/enums)'s bound can be a trait, written after
`enum`, or named. Every member must implement it, with an `impl` for the
member, and a value of the enum has the trait's methods:

```gcsl
type Shape = enum trait {
    fn area(): Float
    fn describe(): String { "a shape of area {this.area()}" }
}

type Shape::Rectangle = { width: Float; height: Float }
type Shape::Circle = { radius: Float }

impl Shape for Shape::Rectangle { fn area(): Float { this.width * this.height } }
impl Shape for Shape::Circle { fn area(): Float { 3.14 * this.radius * this.radius } }

let shapes: List<Shape> = [Shape::Rectangle{ width = 2.0; height = 3.0 }, Shape::Circle{ radius = 1.0 }]
for shape in shapes { shape.describe() }    # ["a shape of area 6.0", "a shape of area 3.14"]
```

`impl Shape for …` implements the enum's trait. A member's payload doesn't
need to fit a trait bound, since the bound says what each member can do,
not what it holds. An enum bounded by a trait is declared at the top level
of a file, as an `impl` is.

A named trait can take type arguments here too. With
`type E = enum Source<Int>`, writing `impl E for E::A` implements
`Source<Int>` for `E::A`. Each member must satisfy that bound, so
`first()` on a value of type `E` gives an `Int`.

A member without an `impl` of its own takes the trait's default methods, so
a trait whose methods all have defaults needs no `impl` at all. That makes
it the bound for an [implicit enum](~gcsl2/language/enums#implicit-enums),
whose members have no declarations to write an `impl` for:

```gcsl
type Problem = enum implicit trait {
    fn message(): String { this.debugString() }
}

Problem::NoPort{ reason = "unset" }.message()    # "Problem::NoPort{{ reason = \"unset\" }}"
```

A member of an implicit enum whose trait requires a method with no default
can't be made without a declaration, and is an error.

A member with a field named as one of the trait's methods is reported with
a warning where it is declared, or, for an implicit member, where it is
made. After a dot the field hides the method, which is reached through the
enum: `Problem.message(value)`.

## Methods after a dot

After a dot, a field that the value's type names wins over a method of the
same name, and the method is reached [through its
type](#calling-a-method-through-its-type). See
[Objects](~gcsl2/language/objects#methods-and-fields).

A value whose type is a trait, or a type parameter or enum bounded by one,
has the trait's methods, whatever fields the types that implement it
have. Inside an `impl` for an object type, `this` names the type's fields
after a dot, and the `impl`'s own methods of those names are reached
through the type.

A method of an `impl` without a trait that a field hides on every value of
its type is reported with a warning, since `.` never reaches it:

```text
warning: every value of `Row` has a field `keys`, which hides this method after a dot
  ╭▸ input.gcsl:2:15
  │
2 │ impl Row { fn keys(): Int { 0 } }
  │               ━━━━
  │
  ├ note: after a dot, a field wins over a method of the same name
  ╰ help: call it through its type, as in `Row.keys(value)`
```
