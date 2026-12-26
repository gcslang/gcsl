---
title: Name your own types
type: concept
description: Give a type a short name, make one that nothing else fits by accident, and let a type take another type.
---

`type` gives a type a name:

```gcsl
type Backup = { from: String; to: String; keep: Int }

fn describe(backup: Backup) { "{backup.from} for {backup.keep} days" }

describe({ from = "Pictures"; to = "/mnt/backup"; keep = 30 })
```

```gcsl result
"Pictures for 30 days"
```

It's only a name. An object with the right fields fits, wherever it came from, and `describe` doesn't care that nobody
called this one a `Backup`.

## Types that shouldn't be mixed up

Both of these are whole numbers, so nothing stops you from swapping them:

```gcsl
fn plan(days: Int, copies: Int) { "{copies} copies for {days} days" }

plan(3, 30)
```

```gcsl result
"30 copies for 3 days"
```

`distinct` makes a type of its own. Its values are made with its name, and nothing else fits:

```gcsl compile_fail
type Days = distinct Int
type Copies = distinct Int

fn plan(days: Days, copies: Copies) { "{copies} copies for {days} days" }

plan(Copies{ 3 }, Days{ 30 })
```

```text result
error: this is a `Copies`, but the parameter `days` is `Days`
  ╭▸ example.gcsls:6:6
  │
6 │ plan(Copies{ 3 }, Days{ 30 })
  ╰╴     ━━━━━━━━━━━ this is a `Copies`

error: this is a `Days`, but the parameter `copies` is `Copies`
  ╭▸ example.gcsls:6:19
  │
6 │ plan(Copies{ 3 }, Days{ 30 })
  ╰╴                  ━━━━━━━━━━ this is a `Days`
```

A `Days` is still a number underneath. It works where an `Int` is wanted, and arithmetic on one gives a plain `Int`:

```gcsl
type Days = distinct Int
let week = Days{ 7 }
week  # Days{ 7 }
week * 2  # 14
```

It can hold an object too: `type Version = distinct { major: Int; minor: Int }`. You can also [give it
methods](~gcsl/reusable-code/methods).

To check or tidy each value as it's made, write a function with the same name as the type:

```gcsl
type Folder = sealed distinct String
fn Folder(path: String): Folder { Folder{ path.trimEnd("/") } }

Folder("Pictures/")
```

```gcsl result
Folder{ "Pictures" }
```

`sealed` is for [a project with several folders](~gcsl/projects/split-a-project-into-files). There, only the folder that
has the type can write `Folder{ … }`, and everybody else has to go through the function.

## Types that take a type

`List<Int>` is a list *of* something. Your own types can do that too:

```gcsl
type Changed<T> = { before: T; after: T }

let days: Changed<Int> = { before = 7; after = 30 }
let folder: Changed<String> = { before = "Pics"; after = "Pictures" }
"{days.after} {folder.after}"
```

```gcsl result
"30 Pictures"
```

`T` stands for whatever is between the angle brackets when the type is used. To say that not everything will do, write
what it has to fit: `Changed<T: Int | Float>`.

## A type that has itself inside

A type can mention itself, which is how you describe a tree:

```gcsl
type Folder = { name: String; folders: List<Folder> }

fn count(folder: Folder): Int {
    1 + folder.folders.map(count).sum()
}

count({
    name = "Pictures"
    folders = [{ name = "2025"; folders = [] }, { name = "2026"; folders = [] }]
})
```

```gcsl result
3
```
