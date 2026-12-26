---
title: Files and folders
type: how-to
description: Read, write, find, copy and remove files, and deal with the ones that aren't there.
---

Import `File` and `Dir` from `"fs"`. Each one names a place on the disk, whether or not there's anything there yet:

```gcsl
import File from "fs"

let list = File("lists/backup.txt")
list.write("Pictures\nMusic\n")
list.append("Documents\n")

list.lines()
```

```gcsl result
["Pictures", "Music", "Documents"]
```

`write` replaces what was in the file. Both make the folder if it's missing.

Paths start at the folder that you run the program from. `Dir.home()` is your home folder.

## Work through a folder

```gcsl
import Dir from "fs"

let pictures = Dir("Pictures")
pictures.file("beach.jpg").write("sand")
pictures.file("2025/snow.jpg").write("snow")
pictures.file("notes.txt").write("hello")

print(pictures.files())
print(pictures.files("*.jpg"))
print(pictures.files("**/*.jpg"))
```

```gcsl result
[File{ "Pictures/beach.jpg" }, File{ "Pictures/notes.txt" }]
[File{ "Pictures/beach.jpg" }]
[File{ "Pictures/2025/snow.jpg" }, File{ "Pictures/beach.jpg" }]
```

`file("beach.jpg")` names a file inside the folder. In a pattern, `*` stands for any part of a name, `?` for one
character, `[bc]` for a `b` or a `c`, and `**/` for any number of folders.

Copy with `copyTo`. Give it a `Dir` to keep the file's name:

```gcsl
import Dir from "fs"

let backup = Dir("Backup")
backup.create()

for photo in Dir("Pictures").files("*.jpg") {
    photo.copyTo(backup, overwrite = true)
}
```

```gcsl result
[File{ "Backup/beach.jpg" }]
```

Without `overwrite = true`, a file that is already there is an error. `create` doesn't mind if the folder exists.

## When something is missing

A file that isn't there throws an error, which you can [catch](~gcsl/errors/throw-and-catch):

```gcsl
import File from "fs"

fn note(name: String) -> {
    try File(name).read() catch err {
        Error::NotFound => "nothing in {name} yet"
        else => throw err
    }
}

note("todo.txt")
```

```gcsl result
"nothing in todo.txt yet"
```

| Error | When |
| --- | --- |
| `Error::NotFound` | There's nothing at that path |
| `Error::AlreadyExists` | A copy or a move would replace something |
| `Error::WrongKind` | It's a folder where a file is wanted, or the other way round |
| `Error::NotEmpty` | You remove a folder with something in it |
| `Error::PermissionDenied` | You aren't allowed to |
| `Error::NotText` | You read a file as text and it isn't |
| `Error::Io` | Anything else. Import `"io"` to catch it by name |

## Temporary files

`Dir.makeTemp()` makes a new empty folder. Nothing removes it for you, so say what should happen [at the
end](~gcsl/when-code-runs/cleanup-and-parallel-work):

```gcsl
import Dir from "fs"

let work = Dir.makeTemp()
defer work.remove(recursive = true)

work.file("list.txt").write("Pictures")
work.files().len()
```

```gcsl result
1
```

## Everything a file can do

| Method | What it does |
| --- | --- |
| `read()`, `lines()`, `readBytes()` | The whole contents, as text, as a list of lines, or as bytes |
| `write(text)`, `append(text)`, `writeBytes(bytes)` | Replace the contents, add to them, or replace them with bytes. `createParents = false` makes a missing folder an error |
| `exists()`, `size()`, `modified()` | Whether there's a file, its length in bytes, and when it last changed |
| `hash()` | The SHA-256 of its contents. `hash("blake3")`, `"sha512"`, `"sha1"` and `"md5"` work as well |
| `copyTo(target)`, `moveTo(target)` | Copy or move it, and give the new file. A target in quotes counts from where you started, not from the file |
| `remove()` | Delete it. `missingOk = true` allows for one that isn't there |
| `open("read")`, `open("write")`, `open("append")` | Read or write [a piece at a time](~gcsl/standard-modules/paths-and-streams) |
| `name()`, `stem()`, `extension()`, `parent()`, `path()` | Parts of its path, without looking at the disk |

## Everything a folder can do

| Method | What it does |
| --- | --- |
| `file(name)`, `dir(name)` | Something inside it |
| `entries()`, `files(pattern)`, `dirs(pattern)` | What's in it, sorted by path |
| `exists()`, `create()` | Whether there's a folder, and make it, along with those above it |
| `copyTo(path)`, `moveTo(path)` | Copy or move everything. The path is the new folder's own |
| `remove()` | Delete it if it's empty. `recursive = true` deletes what's inside too |
| `exec(command)`, `shell(script)` | [Run a command](~gcsl/scripts/run-a-command) in it |
| `name()`, `parent()`, `path()` | Parts of its path |
| `Dir.current()`, `Dir.home()`, `Dir.makeTemp()` | The folder you started in, your home folder, and a new temporary one |
