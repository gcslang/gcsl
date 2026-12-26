---
title: Enums
type: concept
description: Describe a family of related types, tell its members apart, and add to it from somewhere else.
---

An **enum** is a family of types with a name in common. Use one when a thing can be one of several \kinds, and each
\kind has its own fields.

```gcsl
type Target = enum
type Target::Disk = { path: String }
type Target::Server = { host: String; port: Int }

fn describe(target: Target) {
    match target {
        Target::Disk => "the folder {target.path}"
        Target::Server => "{target.host}, port {target.port}"
        else => "somewhere else"
    }
}

[
    describe(Target::Disk{ path = "/mnt/backup" }),
    describe(Target::Server{ host = "nas.local"; port = 22 }),
]
```

```gcsl result
["the folder /mnt/backup", "nas.local, port 22"]
```

The first line declares the family. Each line below adds a **member**, with the family's name, two colons and a name of
its own. You make a value by writing the member and its fields in braces.

After each arrow, `target` is known to be that member, so its own fields can be used.

## Say what they all have

A type after `enum` is something that every member has to have. You can then use it without asking which member it is:

```gcsl
type Target = enum { name: String }
type Target::Disk = { name: String; path: String }
type Target::Server = { name: String; host: String }

fn title(target: Target) { target.name.upper() }

title(Target::Disk{ name = "usb"; path = "/mnt/usb" })
```

```gcsl result
"USB"
```

## Why there's always an `else`

An enum is open: code in another file can add a member. So a `match` on one can't list them all, and needs an `else`.

If you want the list to be closed, name the members you accept. Then GCSL checks that each has a line, and tells you
when one is missing:

```gcsl
type Target = enum
type Target::Disk = { path: String }
type Target::Server = { host: String }

type Known = Target::Disk | Target::Server

fn place(target: Known) {
    match target {
        Target::Disk => target.path
        Target::Server => target.host
    }
}

place(Target::Server{ host = "nas.local" })
```

```gcsl result
"nas.local"
```

## Members made on the spot

Sometimes declaring each member is more work than it's worth. With `implicit`, using a member is enough to make it:

```gcsl
type Problem = enum implicit { folder: String }

fn check(folder: String, days: Int) {
    if days < 1 { Problem::NotKept{ folder = folder; days = days } }
    else if folder == "" { Problem::NoFolder{ folder = folder } }
    else { none }
}

[check("Music", 0), check("Music", 7)]
```

```gcsl result
[Problem::NotKept{ folder = "Music"; days = 0 }, none]
```

Errors in GCSL work this way, so you can throw a new \kind of error without declaring it. See [Throw and
catch](~gcsl/errors/throw-and-catch).

## Or just a few words

If the \kinds have no fields of their own, an enum is more than you need. A type with the allowed words does the job:

```gcsl
type Speed = "slow" | "fast"

fn limit(speed: Speed) { if speed == "slow" { 10 } else { 1000 } }

limit("slow")
```

```gcsl result
10
```
