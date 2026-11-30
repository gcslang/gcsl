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

## Check the result

The value is printed on standard output, and the command exits with status
0. If the value is the empty object, `{}`, nothing is printed: a program
that only computes things for its own use has nothing to show.

The value is printed in its debug form, which is how it would be written in
a program, so a string is printed in quotes, with its escapes:

```sh
target/debug/gcsl2 run -e '"say \"hi\""'
```

```text
"say \"hi\""
```

If the program has an error, nothing is printed on standard output. The
diagnostics go to standard error, and the command exits with status 1:

```text
error: division by zero
  ╭▸ <program>:1:5
  │
1 │ 1 / 0
  ╰╴    ━ this is zero
```

Each diagnostic names the problem, points at the part of the program at
fault, and suggests a fix where it can. A program given with `-e` is called
`<program>` in the location, and one read from standard input `<stdin>`.

A warning, such as one for a binding that is never used, is shown on
standard error too, but the program still runs.

## Color

Diagnostics are colored when standard error is a terminal and the `NO_COLOR`
environment variable is not set. Use `--color always` or `--color never` to
choose for yourself.
