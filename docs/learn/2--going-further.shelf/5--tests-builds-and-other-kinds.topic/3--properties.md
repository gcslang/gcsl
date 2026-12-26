---
title: Properties
type: how-to
description: Attach a note to a definition, such as a time limit, for its kind or a tool to read.
---

A **property** is a note that you attach to a declaration. It doesn't change what the declaration does. It's there for a
kind or a tool to read:

```gcsl
import "inspect"

property timeout(seconds: Int)

defkind test<R>(name: String, body: () -> R) -> String {
    let seconds = inspect.property(body, timeout)?.seconds ?? 10
    "{name} may take {seconds} seconds"
}

#[timeout(300)]
test restores() { assert true }

test plans() { assert true }

[test@restores(), test@plans()]
```

```gcsl result
["restores may take 300 seconds", "plans may take 10 seconds"]
```

`property` declares it, much like a function without a body. `#[timeout(300)]` puts it on the next declaration, and its
arguments are checked like a call's.

`inspect.property` reads it: you get an object with the arguments, or `none` if the declaration doesn't have the
property.

## Declare one

```gcsl no_run
property slow()
property timeout(seconds: Int = 60)
property repeated tag(name: String)

#[slow] #[timeout] #[tag("disk")] #[tag("network")]
fn restore() { "restored" }
```

- **Nothing to say but the name?** Leave out the parentheses, as with `#[slow]`. That works for `#[timeout]` too,
  because `seconds` has a default.
- **`repeated`** lets one declaration have the property more than once. Reading it then gives a list, which is empty
  when there are none.

You can put a property on any declaration: a function, a definition of any kind, a field, a `let`, a type, a trait, an
`impl`, or another property. You can't put one on a statement, an import or a parameter.

## Only fixed values

A tool may read properties without running your program, so their arguments have to be plain to see: numbers, text
without `{…}` in it, `true`, `false`, `none`, types, and lists and objects of those. A name will do if it stands for one
of them:

```gcsl compile_fail
let day = 24
let week = day * 7

property timeout(hours: Int)

#[timeout(day)] fn copy() { "copied" }
#[timeout(week)] fn restore() { "restored" }

[copy(), restore()]
```

```text result
error: a property's argument must be a constant, not a binding whose value is not a constant
  ╭▸ example.gcsls:7:11
  │
7 │ #[timeout(week)] fn restore() { "restored" }
  │           ━━━━
  │
  ├ note: a property is read without running the program, so what it is given is a literal, a type or a member, a list or an object of those, or a name of a binding whose value is one
  ╰ help: give the value itself, or a name of a binding not declared `mut` whose value is a constant
```

`day` is fine, but `week` has to be calculated.
