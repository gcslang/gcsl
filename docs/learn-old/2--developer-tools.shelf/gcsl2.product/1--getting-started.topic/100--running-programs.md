---
title: Running Programs
type: how-to
description: Build the gcsl2 command, run a file or a short program with
  gcsl2 run, and read the value, the diagnostics, and the exit status it
  reports.
related:
  - gcsl2/language/objects
  - gcsl2/language/bindings
  - gcsl2/language/expressions
---

The `gcsl2 run` command runs a program and prints its value. Use it to run a
file, or to try a short program on the command line.

## Before you start

- Rust 1.96 or later.
- A checkout of the `gcsl2` repository.

## Build the command

In the repository, build the command:

```sh
cargo build -p gcsl2-cli
```

The command is `target/debug/gcsl2`.

## Run a file

GCSL files use the `.gcsl` extension. Write a program to a file, such as
`window.gcsl`:

```gcsl
width = 1920
height = 1080
pixels = width * height
```

Pass the file to `gcsl2 run`:

```sh
target/debug/gcsl2 run window.gcsl
```

The file declares fields, so its value is an object of them:

```text
{ width = 1920; height = 1080; pixels = 2073600 }
```

## Run a program from the command line

Pass a short program with `-e`, quoted so the shell leaves it alone:

```sh
target/debug/gcsl2 run -e '2 ** 100 / 3'
```

To read the program from standard input, pass `-` as the file.

A program given with `-e`, or read from standard input, stands alone: it
is in no module, so it can't import a directory by an unquoted path.

## Run a file in a module

A `.gcsl` file in a [module](~gcsl2/language/modules), a directory with a
`mod.gcsl` marker file, shares its directory's scope with the other files
there, and sees the directories above it. Run it as any file:

```sh
target/debug/gcsl2 run build/pkgs/zlib/package.gcsl
```

The command finds the module's top by looking for the marker file in the
file's directory and each one above it, so it can be run from anywhere.
It reads the files the program needs, and no others. The value printed is
the file's own: an object of the fields it declares, or, if it declares
none, its last expression. It is not the directory's.

A `.gcsl` file in no module stands alone. A `.gcsls` file is a script,
which stands alone wherever it is, and imports what it needs. See
[Laying Out a Project](~gcsl2/getting-started/laying-out-a-project).

## Write a message from a program

Use `print` to write a line to standard output. It writes strings as
text and shows other values using their string or debug form: see
[ToString](~gcsl2/language/the-prelude#tostring). Use the
named argument `end` to change what follows the value.

```sh
target/debug/gcsl2 run -e 'print("Building", end = "… "); print("done")'
```

```text
Building… done
```

Use `eprint` to write a message to standard error. Both functions run
in the order you call them. If formatting or writing throws an error,
they [abort](~gcsl2/language/errors#aborts) with that error. The command
reports it, keeps any output already written, and exits with status 1.

To inspect a value in unordered code, use
`debug(value, label = "name")`. When the program computes that call,
it writes the label and the value's debug form to standard error and
passes the value through. You can omit the label.

## Check the result

The command prints the program's value on standard output after any
output from the program itself and exits with status 0. When the value
is the empty object, `{}`, the command skips the value.

The value is printed in its debug form, which is how it would be written in
a program, so a string is printed in quotes, with its escapes:

```sh
target/debug/gcsl2 run -e '"say \"hi\""'
```

```text
"say \"hi\""
```

If execution fails, output already written by the program remains
visible. The command reports the failure on standard error and exits
with status 1. For example, running `1 / 0` gives this diagnostic.

```text
error: division by zero
  ╭▸ <program>:1:5
  │
1 │ 1 / 0
  ╰╴    ━ this is zero
```

Each diagnostic names the problem, points at the part of the program at
fault, and suggests a fix where it can. A program given with `-e` is called
`<program>` in the location, and one read from standard input `<stdin>`. A
file is named by its path from the current directory, and a diagnostic
about two files, such as a name declared in both, shows each.

A warning, such as one for a binding that is never used, is shown on
standard error too, but the program still runs.

## Color

Diagnostics are colored when standard error is a terminal and the `NO_COLOR`
environment variable is not set. Use `--color always` or `--color never` to
choose for yourself.
