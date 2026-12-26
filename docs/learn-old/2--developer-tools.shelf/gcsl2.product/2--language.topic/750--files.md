---
title: Files and Directories
type: concept
description: How to name a file, read and write text and bytes, and manage
  directories.
related:
  - gcsl2/language/artifacts
  - gcsl2/language/bytes
  - gcsl2/language/paths
  - gcsl2/language/streams
---

Import `File` and `Dir` from `"fs"`. Constructing either from a string
or a `Path` gives the place a name. You can use `name()`, `parent()`, and
`path()` without touching the disk.

```gcsl
import File, Dir from "fs"

let report = Dir("build").file("report.txt")
report.write("First line\n")
report.append("Second line\n")
assert report.lines() == ["First line", "Second line"]
```

The command executes operations that touch disk in source order.
`write` replaces the text and `append` adds to it. Both create missing
parent directories by default. Pass `createParents = false` to require
the directory to exist. `read()` gives the whole text, `size()` gives
the byte count, and `hash()` gives the SHA-256 digest in lowercase hex.
To select a different digest, pass `"sha512"`, `"blake3"`, `"sha1"`, or
`"md5"` to `hash`. It reads the file in chunks.
`modified()` gives the time of the last change as an `Instant`.

Use `readBytes()` to get all the bytes, including data that isn't UTF-8.
`writeBytes(bytes)` replaces the file and creates parent directories by
default, with the same `createParents` option as `write`.

For incremental access, use `open()` for reading or pass `mode = "write"`
or `mode = "append"`. The result is an `io.Handle`. Its `lines()` pulls
from the open file. Calling `lines()` directly on a file reads the
whole file into a list. On a handle, `readBytes(count)` reads up to
`count` bytes and `writeBytes(bytes)` writes at the current position.

`Dir.current()` and `Dir.home()` give the starting directory and home
directory. `dir(relative)` and `file(relative)` join a relative path.
`entries()` lists immediate children sorted by path. Use `files()` or
`dirs()` to list one kind. Both accept a pattern relative to the
directory. `*` matches within a name, `?` matches one character,
`[abc]` matches any of the three letters, and `**` crosses directory
boundaries. For example, `dir.files("**/*.gcsl")` finds source files
in the directory and its descendants. Recursive matching skips
directory links. An invalid pattern throws `Error::Io`.

`exists()` checks
the kind, so naming a directory with `File` gives `false`.

`create()` creates a directory and missing parents. `Dir.makeTemp()`
makes a fresh directory that persists until you remove it. `remove()`
requires the file or directory to exist unless you pass
`missingOk = true`. Removing a nonempty directory requires
`recursive = true`.

`copyTo(target)` and `moveTo(target)` give the new file or directory.
For a file, passing a `Dir` keeps the file's name. For a directory the
target names the new directory itself. An existing destination throws
`Error::AlreadyExists` unless you specify `overwrite = true`. Replacing
a nonempty directory can still fail. Tree copies reject symbolic links
and special files.

Import `"io"` to catch `Error::Io`. Other common errors include
`Error::NotFound`, `Error::PermissionDenied`, `Error::NotText`, and
`Error::NotEmpty`.

## POSIX

Import `"posix"` to use `file.mode()`, `file.setMode(0o755)`, and
`handle.descriptor()`. `posix.handle(descriptor)` looks up a standard
stream or an open file belonging to this program. An unknown or closed
descriptor throws `Error::InvalidArgument`.
