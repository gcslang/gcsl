---
title: Immutable Files, Directories, and Tool Results
type: concept
description: Pass a file to a function, edit a copy, and save the result
  without silently replacing a newer edit.
related:
  - gcsl2/language/files
  - gcsl2/language/commands
---

Import `"artifact"` when a function should receive the contents of a
file. A value of type `artifact.File` keeps its version even when the
file on disk changes. Use [`"fs"`](~gcsl2/language/files) when you
want a path that reads the current file each time.

## Edit a file

Run this script in a directory where `notes.txt` does not exist.

```gcsl
import "artifact" as art

let mut notes = art.textFile("first").save("notes.txt")
let original = notes
notes := notes.write("second").save()
assert original.read() == "first"
assert notes.read() == "second"
assert (try original.write("third").save()) is Error::SaveConflict
```

To start with an existing file, use `art.snapshot("notes.txt")`.
It reads a regular file once. A symbolic link in place of the file
is an error. The snapshot remembers the path and the original contents
and permissions. Calling `write(text)` makes a new value. It leaves
the earlier value and the file on disk alone.

`save()` returns a snapshot of the version it wrote. Keep that return
value if you plan to edit again. A change to the original contents or
permissions, or removal of the file, causes `Error::SaveConflict`.
A new value needs a destination. Saving to a new path also raises a
conflict if a file is already there. Use `save(force = true)` or
`save("notes.txt", force = true)` to replace it deliberately.

The script writes a temporary file beside the destination and renames
it into place. The conflict check cannot prevent another program from
changing an existing file between the check and the rename. Saving
replaces the file and does not preserve its owner or extended metadata.

## Assemble a directory

An `art.Dir` holds files by relative path. Nest objects or other
directories to describe the layout. You can also use a path such as
`"share/app/version"` as a key. Each edit returns a new directory.

```gcsl
import "artifact" as art

let version = art.textFile("1\n")
let base = art.dir({ share = { app = { version = version } } })
let docs = art.dir({ share = { app = { notes = art.textFile("Hi") } } })
let bundle = base.merge(docs)
assert bundle.members() == ["share/app/notes", "share/app/version"]
assert bundle.member("share/app/notes").read() == "Hi"
assert bundle.remove("share/app").members() == []
assert base.members() == ["share/app/version"]
```

Use `put(path, file)` to add or replace one file and `remove(path)` to
drop a file or its entire subtree. `merge` combines the two layouts.
At a shared path it keeps the left file when the bytes and executable
flag match. Otherwise it throws `Error::MergeConflict`. Use
`base.merge(docs, overwrite = true)` to choose the right file without
reading either copy.

Names use `/` between components. Empty components, `.`, `..`,
backslashes, line breaks, and absolute paths are invalid. Two spellings
of one path in a constructor, or a file that would also have to be a
directory, cause `Error::Io`. Only regular files are represented.
Empty subdirectories have no entries.

## Save directory edits

Run this example in a fresh working directory.

```gcsl
import "artifact" as art
import File from "fs"

art.dir({ config = art.textFile("first") }).save("stage")
let original = art.snapshotDir("stage")
File("stage/notes").write("another edit")
let saved = original.put("config", art.textFile("second")).save()
assert saved.member("notes").read() == "another edit"
assert original.member("config").read() == "first"
```

Saving back to the original path applies only your additions, changes,
and deletions. It preserves unrelated edits, even with `force = true`.
The returned directory includes those edits and becomes the new
baseline. A merge keeps the left directory's baseline. Saving to a
different path overlays the whole layout on that destination.

If another writer changed a file you also changed or deleted, saving
throws `Error::SaveConflict` unless the disk already matches your
result. Use `force = true` to choose your version. Use `mirror = true`
to restore the full set of files, including removing extra files.
Removing a file added since the snapshot also requires `force = true`.
Even a forced save cannot turn a directory into a file or vice versa.

Snapshots and saves read the whole directory and reject symbolic links
and special files. Use a dedicated output directory. The script checks
for conflicts and obtains the file contents before it starts writing.
Each file is replaced separately. A later disk failure or concurrent
edit can leave some changes applied. Use a single writer when saving.

## Pass results to another tool

A function can describe a command without running it. It takes file
values as inputs and returns a tree of results. Select one file with
`member(path)` or list the sorted relative paths with `members()`.
Use `tree.asDir()` to list all outputs and arrange them in a directory.
Use `dir.files()` to pass its flat map of names and files to a command.

```gcsl
import "artifact" as art

fn upper(src: art.File): art.File {
    let args = ["-ec", "tr a-z A-Z < input > /out/result"]
    art.action("upper case", "sh", args, { input = src }).member("result")
}

let input = art.textFile("hello")
assert upper(input).read() == "HELLO"
```

Only an observation such as `read()`, `members()`, or `save()` needs
the result. Passing a file into another command leaves the work pending.
The script host keeps the outputs of a tree for later uses of that tree.
`read()` decodes UTF-8 and raises `Error::NotText` for binary data.
You can pass binary files between commands or save them without decoding
them. Import `"io"` to handle `Error::Io` from a failed tool or file
operation.

## Choose a host

The command line supplies live file access. The operations `snapshot`
and `save` are ordered. A host can instead supply immutable inputs and
schedule commands itself. Keep those ordered operations outside a
library that needs to work in both environments.

The script runner for tool commands requires Linux and
Bubblewrap at `/usr/bin/bwrap`. Use a program name from `/usr/bin`.
The command starts in `/work` with only the files in the input object
there. Write regular files under `/out`. Paths within both trees must
be relative and cannot contain empty components, `.`, or `..`.

Use trusted scripts and tools. The runner gives commands a private
network namespace and temporary directory. They can read the system
tools, headers, and libraries under `/usr`, `/bin`, `/lib`, and
`/lib64` where available. System updates can change the results. There
is no shared or persistent script cache.
