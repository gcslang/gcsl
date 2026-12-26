---
title: Missing values
type: concept
description: Say that something might not be there, supply a default, and leave a field out.
---

`none` means that something isn't there. A type that allows it ends in `?`, so `Int?` is a whole number or `none`.

GCSL won't let you forget the second possibility:

```gcsl invalid
fn weeks(days: Int?) { days / 7 }
```

```text result
error: `/` works on numbers, not `Int | None`
  ╭▸ example.gcsls:1:24
  │
1 │ fn weeks(days: Int?) { days / 7 }
  ╰╴                       ━━━━ this is `Int | None`
```

There are three ways to deal with it.

## Use something else

`??` gives what is on its right when the left is `none`:

```gcsl
fn weeks(days: Int?) { (days ?? 7) / 7 }

[weeks(21), weeks(none)]
```

```gcsl result
[3.0, 1.0]
```

## Read on only if it's there

`?.` reads a field or calls a method, unless there is nothing to read from. Then you get `none`:

```gcsl
fn port(server: { name: String; port: Int }?) { server?.port ?? 22 }

[port({ name = "nas"; port = 2222 }), port(none)]
```

```gcsl result
[2222, 22]
```

## Ask

Inside the `if`, GCSL knows that the value is there:

```gcsl
fn weeks(days: Int?) {
    if days == none { return "for ever" }
    "{days / 7} weeks"
}

[weeks(21), weeks(none)]
```

```gcsl result
["3.0 weeks", "for ever"]
```

After an `if` that always leaves the function, the rest of the function knows it too.

## Fields that can be left out

Put the `?` after a field's *name* to say that an object doesn't need to have it:

```gcsl
type Backup = { from: String; keep?: Int }

fn days(backup: Backup) { backup.keep ?? 7 }

[days({ from = "Pictures"; keep = 30 }), days({ from = "Music" })]
```

```gcsl result
[30, 7]
```

With `keep: Int?` instead, the field has to be there, and can hold `none`.

## Where `none` comes from

- An `if` without an `else`, when the answer is `false`.
- Methods that look for something: `get`, `first`, `last`, `indexOf`, `max` of an empty list.
- You, when you write it.

It's not an error, and nothing is printed or thrown when it turns up. If a missing value means that the program can't go
on, say so with [`throw`](~gcsl/errors/throw-and-catch):

```gcsl fails
let folders: { [String]: String } = { photos = "/home/ada/Pictures" }
folders.get("music") ?? throw "no folder for music"
```

```text result
error: no folder for music
  ╭▸ example.gcsls:2:25
  │
2 │ folders.get("music") ?? throw "no folder for music"
  ╰╴                        ━━━━━━━━━━━━━━━━━━━━━━━━━━━ this was thrown, and nothing caught it
```
