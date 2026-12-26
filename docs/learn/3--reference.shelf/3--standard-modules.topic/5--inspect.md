---
title: Inspect
type: reference
description: Ask about functions, definitions, types and expressions while the program runs.
---

`"inspect"` is for code that works on other code, such as a test runner. Most programs never need it.

## Functions and definitions

```gcsl
import "inspect"

property slow()

defkind test(name: String, body: Thunk<Any>) {
    name = name
    line = inspect.definition(body)?.line
    slow = inspect.property(body, slow) != none
}

#[slow]
test restores(folder: String) { folder }

[test@restores("Pictures")]
```

```gcsl result
[{ name = "restores"; line = 12; slow = true }]
```

| Function | What it gives |
| --- | --- |
| `definition(f)` | Where it was written: its `kind`, `name`, `directory`, `file` and `line`. For a function without a name, `none` |
| `property(f, p)` | The [property](~gcsl/tests-builds-and-other-kinds/properties) `p` that was put on it |
| `parameters(f)` | A list with the `name` and `type` of each parameter, and whether it `hasDefault` |
| `args(body)` | In a kind, the arguments that a definition was called with |
| `throws(f)` | The type of the errors that it can throw |
| `isOrdered(f)` | Whether a call is [ordered](~gcsl/when-code-runs/ordered-code) |
| `isPure(f)` | Whether it's certain that a call only works something out |

## Types

A type's name [can be used as a value](~gcsl/the-language/syntax-and-operators#types), so you can ask about it:

```gcsl
import "inspect"

type Plan = { from: String; days: Int }
type Target = enum
type Target::Disk = { path: String }

[inspect.fields(Plan), inspect.members(Target)]
```

```gcsl result
[{ from = String; days = Int }, [Target::Disk]]
```

| Function | What it gives |
| --- | --- |
| `name(T)` | Its name, or `none` |
| `fields(T)` | An object type's fields, with their types |
| `members(E)` | An enum's members |
| `payload(T)` | What a `distinct` type or a member holds |
| `implements(T, Trait)` | Whether it has the trait |

## Expressions

`explain` runs a [thunk](~gcsl/reusable-code/pass-code-around) and tells you how it got its value. It's how you'd write
an `assert` of your own:

```gcsl
import "inspect"

fn check(condition: Thunk<Bool>) {
    let found = inspect.explain(condition)
    if found.value { "ok" } else {
        let parts = found.parts.map(p => "{p.text} is {p.value.debugString()}")
        "{found.text}, where " + parts.join(", ")
    }
}

let keep = 3
check(keep * 2 > 7)
```

```gcsl result
"keep * 2 > 7, where keep * 2 is 6, 7 is 7, keep is 3"
```

## Values

| Function | What it gives |
| --- | --- |
| `raw(value)` | How the value looks without its own `Debug` |
| `identical(a, b)` | Whether two values have the same contents, ignoring any `Equatable` |
| `identity(value)` | A code for the way the value is worked out, without working it out. Two that come out the same in different ways have different codes |
