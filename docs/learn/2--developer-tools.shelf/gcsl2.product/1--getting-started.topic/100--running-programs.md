---
title: Evaluating Expressions
type: how-to
description: Build the gcsl2 command, evaluate an expression with gcsl2 eval,
  and read the value, the diagnostics, and the exit status it reports.
related:
  - gcsl2/language/numbers
  - gcsl2/language/expressions
---

The `gcsl2 eval` command evaluates one expression and prints its value. Use
it to try the language, or to check how an expression behaves.

## Before you start

- Rust 1.96 or later.
- A checkout of the `gcsl2` repository.

## Evaluate an expression

1. In the repository, build the command:

   ```sh
   cargo build -p gcsl2-cli
   ```

2. Pass the expression as one argument, quoted so the shell leaves it alone:

   ```sh
   target/debug/gcsl2 eval '2 ** 100 / 3'
   ```

## Check the result

The value is printed on standard output, and the command exits with status
0:

```text
4.2255020007607644e29
```

If the expression has an error, nothing is printed on standard output. The
diagnostics go to standard error, and the command exits with status 1:

```text
error: division by zero
  ╭▸ <expression>:1:5
  │
1 │ 1 / 0
  ╰╴    ━ this is zero
```

Each diagnostic names the problem, points at the part of the expression at
fault, and suggests a fix where it can. The expression is called
`<expression>` in the location.

## Color

Diagnostics are colored when standard error is a terminal and the `NO_COLOR`
environment variable is not set. Use `--color always` or `--color never` to
choose for yourself.
