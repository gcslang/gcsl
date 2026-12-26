---
title: Declare a kind
type: how-to
description: Add a word of your own for a sort of definition, and decide what happens to each one's body.
---

Declare a kind with `defkind`. It's a function that receives a definition's name and its body, and gives back whatever
the definition should turn into:

```gcsl
defkind backup(name: String, body: Thunk<{ from: String; days: Int }>) {
    { name = name; ...body() }
}

backup photos() { from = "Pictures"; days = 30 }
backup music() { from = "Music"; days = 7 }

[backup@photos(), backup@music()]
```

```gcsl result wrap
[{ name = "photos"; from = "Pictures"; days = 30 }, { name = "music"; from = "Music"; days = 7 }]
```

A kind always has these two parameters. `body` is a function with nothing left to pass: you call it with `body()`, as
often as you like, or not at all. If the definition has parameters, they're already filled in.

## Say what a body must give

The type of `body` is checked against every definition. Leave out the days, or get them wrong, and the mistake is
reported where it was made:

```gcsl compile_fail
defkind backup(name: String, body: Thunk<{ from: String; days: Int }>) {
    { name = name; ...body() }
}

backup photos() { from = "Pictures"; days = "30" }
```

```text result
error: this gives an object, `{ from: "Pictures"; days: "30" }`, but a definition of `backup` must give an object, `{ from: String; days: Int }`
  ╭▸ example.gcsls:5:8
  │
1 │ defkind backup(name: String, body: Thunk<{ from: String; days: Int }>) {
  │                              ──────────────────────────────────────── `backup`'s body parameter is `Thunk<{ from: String; days: Int }>`
  ┆
5 │ backup photos() { from = "Pictures"; days = "30" }
  ╰╴       ━━━━━━
```

If any type will do, give the kind a type parameter: `defkind test<R>(name: String, body: () -> R)`.

## Choose whether bodies may do things

The type of `body` settles that as well:

| `body` | A definition may | The kind is written |
| --- | --- | --- |
| `Thunk<R>` | Only work out a value | `defkind build<R>(…): R { … }` |
| `() -> R` | Print, write files, run commands | `defkind test<R>(…) -> R { … }` |

Prefer the first when it's enough. GCSL can then [leave out or reuse](~gcsl/when-code-runs/values-wait-until-needed) the
work, which matters for a build.

## Keep the body for later

A kind can put the body in what it gives back. Here, nothing is worked out until somebody asks for `plan`:

```gcsl
defkind backup<R>(name: String, body: Thunk<R>) {
    { name = name; plan = body() }
}

backup photos() { throw "the disk is missing" }

backup@photos().name
```

```gcsl result
"photos"
```

## One kind for each member of an enum

A kind can go with an [enum](~gcsl/types/enums), to give each member its own definitions. Name the kind after the enum,
and take the member between the name and the body:

```gcsl
type Target = enum
type Target::Disk = { path: String }
type Target::Server = { host: String }

defkind Target<T: Target>(name: String, member: Type<T>, body: Thunk<T>) {
    { name = name; on = member; place = body() }
}

Target::Disk usb() { Target::Disk{ path = "/mnt/usb" } }
Target::Server nas() { Target::Server{ host = "nas.local" } }

[Target::Disk@usb(), Target::Server@nas()]
```

```gcsl result wrap
[{ name = "usb"; on = Target::Disk; place = Target::Disk{ path = "/mnt/usb" } }, { name = "nas"; on = Target::Server; place = Target::Server{ host = "nas.local" } }]
```

Each body is checked for its own member, so `Target::Disk usb()` has to give a disk.

## Add more to a definition

A kind can't have more parameters. To let people say more about a definition, such as how long a test may take, use a
[property](~gcsl/tests-builds-and-other-kinds/properties).
