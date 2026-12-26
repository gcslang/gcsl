---
title: Traits
type: concept
description: Describe something that different types can do, make your types do it, and use it to fit in with operators, loops and strings.
---

A **trait** is a list of methods that a type can have. Code that asks for the trait works with every type that has them:

```gcsl
type Target = trait {
    fn title(): String
    fn describe(): String { "a copy on {this.title()}" }
}

type Disk = distinct { path: String }
type Server = distinct { host: String }

impl Target for Disk { fn title(): String { this.path } }
impl Target for Server {
    fn title(): String { this.host }
    fn describe(): String { "a copy across the network, on {this.host}" }
}

fn list(targets: List<Target>) { for target in targets { target.describe() } }

list([Disk{ path = "/mnt/usb" }, Server{ host = "nas.local" }])
```

```gcsl result
["a copy on /mnt/usb", "a copy across the network, on nas.local"]
```

`title` has no body, so every type has to supply it. `describe` has one, which a type gets unless it writes its own.

`impl Target for Disk` says that a `Disk` has the trait. GCSL reports any method that you left out.

## Fit in with the language

GCSL's own behaviour goes through traits, so your types can take part. This one decides how a value looks inside a
string:

```gcsl
type Version = distinct { major: Int; minor: Int }

impl ToString for Version { fn toString(): String { "{this.major}.{this.minor}" } }

"GCSL {Version{ major = 1; minor = 4 }}"
```

```gcsl result
"GCSL 1.4"
```

And this one gives them an order, so that you can compare and sort them:

```gcsl
type Version = distinct { major: Int; minor: Int }

impl Comparable for Version {
    fn compare(other: Version): Int {
        let major = this.major - other.major
        if major != 0 { major } else { this.minor - other.minor }
    }
}

let old = Version{ major = 1; minor = 4 }
let new = Version{ major = 1; minor = 10 }
[new > old, [new, old].max() == new]
```

```gcsl result
[true, true]
```

`compare` gives a number below zero if this one comes first, 0 if neither does, and a number above zero otherwise.

| Trait | What it's for |
| --- | --- |
| `ToString`, `Debug` | How a value looks in a string, and when a program prints its result |
| `Comparable`, `Equatable` | `<`, `>` and sorting, and `==` |
| `Add`, `Subtract`, `Multiply`, `Divide` and others | `+`, `-`, `*`, `/` and the rest of the operators |
| `Iterable`, `Contains`, `Index` | `for`, `in`, and square brackets |
| `Error` | An error's message |

[Syntax and operators](~gcsl/the-language/syntax-and-operators) has the methods that each one needs.

## Traits that take a type

The trait for `+` has to say what goes on the right and what comes out. Those are its type parameters:

```gcsl
type Days = distinct Int

impl Add<Days, Days> for Days {
    fn add(other: Days): Days { Days{ (this: Int) + (other: Int) } }
}

Days{ 7 } + Days{ 30 }
```

```gcsl result
Days{ 37 }
```

`(this: Int)` treats the value as a plain number. Without it, the `+` inside would call this same method again, without
end.

## Give everything a trait

`default impl` gives a trait to many types at once, and gives way to any other `impl`:

```gcsl
type Label = trait { fn label(): String }

default impl Label for Any { fn label(): String { this.debugString() } }
impl Label for String { fn label(): String { this } }

["photos".label(), 30.label(), [1, 2].label()]
```

```gcsl result
["photos", "30", "[1, 2]"]
```

## Trait, enum or union?

- **A union**, such as `Disk | Server`, when you know all the types and want GCSL to check that you handle each.
- **[An enum](~gcsl/types/enums)** when they're a family with a name, and others may add to it.
- **A trait** when what matters is what a type can do, and not which one it is.

An enum can ask for a trait as well: `type Target = enum trait { … }` makes every member supply its methods.
