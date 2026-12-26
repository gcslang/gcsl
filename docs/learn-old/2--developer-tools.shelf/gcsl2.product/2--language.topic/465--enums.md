---
title: Enums
type: concept
description: How a GCSL 2 enum makes an open family of distinct types, how
  its members are declared, made, and matched, why a match over an enum needs
  an else arm, and how an implicit enum makes a member wherever one is made.
related:
  - gcsl2/language/declaring-types
  - gcsl2/language/if-and-match
  - gcsl2/language/traits-and-methods
---

An enum is a family of [distinct types](~gcsl2/language/declaring-types),
its members, under one name. A value of any member is a value of the enum,
so code can take any member and match on which one it was given:

```gcsl
type Toolchain = enum { root: String }
type Toolchain::C = { root: String; compiler: String }
type Toolchain::Rust = { root: String }

fn describe(toolchain: Toolchain): String {
    match toolchain {
        Toolchain::C => "C with {toolchain.compiler}"
        Toolchain::Rust => "Rust"
        else => "another toolchain"
    }
}
describe(Toolchain::C{ root = "/usr"; compiler = "cc" })    # "C with cc"
```

## Declaring an enum

`type Name = enum` declares an enum. A type after `enum` is its bound:
every member's payload must fit inside it, so code that takes the enum can
use what the bound allows. In `describe`, every `Toolchain` has a `root`,
so `toolchain.root` can be read from any of them. An enum without a bound
takes members of any type.

The bound can be a trait instead, which every member must implement, so
code that takes the enum can call the trait's methods. See
[Enums bounded by a trait](~gcsl2/language/traits-and-methods#enums-bounded-by-a-trait).

A member is declared as a type whose name is the enum's, then `::`, then
the member's own name: `type Toolchain::C = …`. Each member is a distinct
type, so its values are made with its name and braces, and a plain value
doesn't fit it:

```gcsl
type Toolchain = enum { root: String }
type Toolchain::Rust = { root: String }
let rust = Toolchain::Rust{ root = "/opt/rust" }
[rust, rust.root, rust is Toolchain]    # [Toolchain::Rust{ root = "/opt/rust" }, "/opt/rust", true]
```

The enum itself has no values of its own, so `Toolchain{ … }` is an error.
Two values of one member are equal when their payloads are, and values of
different members are never equal.

## Enums are open

Any code that can see an enum can add a member to it, in any block:

```gcsl
type Toolchain = enum { root: String }
let zig = {
    type Toolchain::Zig = { root: String }
    Toolchain::Zig{ root = "/opt/zig" }
}
zig is Toolchain    # true
```

A member is seen where its declaration is, as any type is, but its values
can go anywhere a `Toolchain` can.

Because a member can be added anywhere, a `match` over a value of an
enum's type can never list them all, so it needs an `else` arm:

```text
error: this `match` does not handle every value
  ╭▸ input.gcsl:3:28
  │
3 │ fn f(t: Toolchain) { match t { Toolchain::C => 1 } }
  │                            ━ this can also be `Toolchain`
  │
  ├ note: an enum is open: code anywhere it can be seen can add a member, so a `match` over one needs an `else` arm
  ╰ help: add an arm for what is missing, or an `else` arm
```

A value whose type is a union of members, rather than the enum, needs no
`else`, because the arms can list every member it can be:

```gcsl
type Toolchain = enum { root: String }
type Toolchain::C = { root: String; compiler: String }
type Toolchain::Rust = { root: String }
let toolchain: Toolchain::C | Toolchain::Rust = Toolchain::Rust{ root = "/opt/rust" }
match toolchain {
    Toolchain::C => "c"
    Toolchain::Rust => "rust"
}    # "rust"
```

## Implicit enums

An implicit enum makes a member wherever one is made, without a
declaration. It suits a family of values that each say what happened, such
as the problems a check can find:

```gcsl
type Problem = enum implicit { reason: String }

fn check(port: Int?, name: String) {
    if port == none { Problem::NoPort{ reason = "unset" } }
    else if name == "" { Problem::NoName{ reason = "empty" } }
    else if port == 0 { Problem::NoPort{ reason = "zero" } }
    else { none }
}

let problem = check(0, "zlib")
match problem {
    Problem::NoPort => "no port: {problem.reason}"
    Problem::NoName => "no name"
    None => "fine"
}    # "no port: zero"
```

`Problem::NoPort{ … }` makes a value of the member `Problem::NoPort`, whose
type is the fields it is made with. A made member keeps the literal types of
its fields, so `Problem::NoPort{ reason = "unset" }` has the field type
`"unset"`. Its payload must still fit the enum's bound.

Where values of one member made in different places meet, as the branches
of `check` do, their field types are joined: the result of `check` is a
`Problem::NoPort` whose `reason` is `"unset" | "zero"`, a
`Problem::NoName`, or `none`.
A member is its name and its fields, so two values of one member made with
different field names are an error that points at both:

```text
error: two members `Problem::A` with different fields meet here
  ╭▸ input.gcsl:2:17
  │
2 │ fn f(c: Bool) { if c { Problem::A{ x = 1 } } else { Problem::A{ y = 2 } } }
  │                 ━━━━━━━┬──────────────────━━━━━━━━━━┬──────────────────━━
  │                        │                            │
  │                        │                            `Problem::A` is made here
  │                        `Problem::A` is made here
  │
  ├ note: one is `{ x: 1 }`, the other `{ y: 2 }`
  ╰ note: a member of an implicit enum is its name and its fields, so two of one name must have fields of the same names where they meet
```

A member made this way has no declaration to name it by, so its name can be
used as a type only in a `match` arm, or after `is`, on a value whose type
holds it, such as `problem is Problem::NoPort`. Elsewhere, write the type
of a value that holds members as the enum: `Problem`.

An implicit enum can have declared members too. A member declared with
`type Problem::Code = …` is a type like any other, and making it checks
the fields against its declaration rather than making a new member.
