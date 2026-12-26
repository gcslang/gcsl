---
title: Install it
type: how-to
description: Build the gcsl2 command with Cargo, and check that it works.
---

You need Rust 1.96 or later. Then run:

```console
$ cargo install --git https://github.com/gcslang/gcsl gcsl2-cli --locked
```

It takes a few minutes. Try it:

```console
$ gcsl2 run -e '1 + 2 * 3'
7
```

> [!NOTE] Why the 2?
> This is the second version of GCSL, and it isn't compatible with the first. An older command called plain `gcsl` can't
> run the code on these pages.

> [!TIP] Which one do I have?
> GCSL has no numbered releases yet, so you get the newest code. `cargo install --list` shows the commit that yours was
> built from, and `--rev` with a commit gets you that one again.

## Run some code

`-e` runs the text you give it. That's handy for a quick look at something:

```console
$ gcsl2 run -e '"Hello".upper()'
"HELLO"
```

Anything longer goes in a file:

```gcsl title="hello.gcsls"
name = "Ada"
greeting = "Hello, {name}"
```

```console
$ gcsl2 run hello.gcsls
{ name = "Ada"; greeting = "Hello, Ada" }
```

A file that ends in `.gcsls` stands alone, like the ones in this section. One that ends in `.gcsl` can be [part of a
project](~gcsl/projects/split-a-project-into-files).

## Set up your editor

`gcsl2 lsp` is a language server. An editor that knows how to use one can show mistakes as you type, complete names, and
tell you the type of whatever you point at. See [Command line and editor](~gcsl/the-language/command-line-and-editor).
