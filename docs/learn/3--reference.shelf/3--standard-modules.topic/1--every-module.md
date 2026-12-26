---
title: Every module
type: reference
description: The modules that come with GCSL, where each is explained, and the small ones in full.
---

Import these by name, in quotes. Nothing needs installing.

| Module | What's in it |
| --- | --- |
| `"fs"` | [Files and folders](~gcsl/scripts/files-and-folders): `File`, `Dir` |
| `"process"` | [Commands](~gcsl/scripts/run-a-command): `exec`, `shell`, `find`, and `exit` |
| `"env"` | [Arguments and environment variables](~gcsl/scripts/arguments-and-input): `args`, `get`, `all`, `platform` |
| `"io"` | [Standard input and output, and open files](~gcsl/standard-modules/paths-and-streams): `stdin`, `stdout`, `stderr` |
| `"path"` | [Paths](~gcsl/standard-modules/paths-and-streams): `Path` |
| `"json"`, `"toml"` | [Documents](~gcsl/scripts/json-and-toml): `parse`, `write` |
| `"time"` | [Dates and lengths of time](~gcsl/standard-modules/time): `Instant`, `Duration`, `now`, `sleep` |
| `"regex"` | [Regular expressions](~gcsl/standard-modules/regular-expressions) made from a string: `Regex` |
| `"inspect"` | [Questions about functions and types](~gcsl/standard-modules/inspect) |
| `"random"` | [Random values](#random) |
| `"data"` | [What a document can hold](#data): `Data`, `ToData` |
| `"posix"` | [File modes and descriptors](#posix) |
| `"artifact"` | [Files as values](#artifact), for build tools |

A program that embeds GCSL may leave some of these out, or add its own.

## random

```gcsl no_run
import "random"

print(random.int(1..=6))
print(random.float())
print(random.choice(["photos", "music"]))
print(random.shuffle([1, 2, 3]))
print(random.token())
```

```gcsl result ignore
4
0.7312094521098237
"music"
[3, 1, 2]
"9f2c41d07be6a35814f0c2d9b7a6e350"
```

- `int` picks from a range, and `float` gives a number from 0 up to but not including 1.
- `choice` gives `none` for an empty list.
- `token` gives 32 hexadecimal digits, or as many as you ask for: `token(length = 8)`. The numbers come from the
  operating system, so you can use them for passwords.

## data

`Data` is the type of everything that JSON and TOML can hold: `none`, booleans, numbers, strings, and lists and objects
of those. It's what `json.parse` gives if you don't name a type. `ToData` is the trait that [says how your type is
written](~gcsl/scripts/json-and-toml#say-how-your-own-type-is-written).

## posix

Importing `"posix"` adds a few methods for Linux and similar systems:

```gcsl
import "posix"
import File from "fs"

let script = File("backup.sh")
script.write("echo done\n")
script.setMode(0o755)

script.mode() == 0o755
```

```gcsl result
true
```

An [open file](~gcsl/standard-modules/paths-and-streams) gets `descriptor()`, and `posix.handle(1)` gives the open file
with that number.

## artifact

A `File` from `"fs"` is a place on the disk, and what's there can change. One from `"artifact"` is the contents
themselves. It never changes, so a function without `->` can work with it:

```gcsl
import "artifact" as art

let app = art.dir({
    bin = { backup = art.textFile("echo backing up\n") }
    share = { backup = { VERSION = art.textFile("1.4\n") } }
})

[app.members(), app.member("share/backup/VERSION").read()]
```

```gcsl result
[["bin/backup", "share/backup/VERSION"], "1.4\n"]
```

**Read from the disk** with `art.snapshot(path)` and `art.snapshotDir(path)`, and **write to it** with `save(path)`.
Both are ordered. If you read a file, change it, and `save()` it, but somebody else changed it in the meantime, you get
an `Error::SaveConflict`. `save(force = true)` replaces it anyway.

**Change a directory** with `put(path, file)`, `remove(path)` and `merge(other)`. Each gives a new directory.

**Run a tool** with `action`. It gives a tree of the files that the command leaves in `/out`, and only runs if somebody
needs one of them. `member(path)` picks a file from the tree, and `asDir()` makes a directory of it all:

```gcsl no_run
import "artifact" as art

fn upper(source: art.File): art.File {
    let steps = "tr a-z A-Z < input > /out/result"
    art.action("upper case", "sh", ["-c", steps], { input = source }).member("result")
}

upper(art.textFile("hello")).read()
```

The command sees only the files that you give it, by the names in the last argument, and has no network. With `gcsl2`
this needs Linux and [Bubblewrap](https://github.com/containers/bubblewrap). A build tool may run it somewhere else.
