---
title: Command line and editor
type: reference
description: The gcsl2 command and its options, and how to get mistakes, types and colours in your editor.
---

## `gcsl2 run`

Runs a program and prints its value:

| Command | What it does |
| --- | --- |
| `gcsl2 run backup.gcsls` | Run a file |
| `gcsl2 run backup.gcsls Pictures 7` | Give it [arguments](~gcsl/scripts/arguments-and-input) |
| `gcsl2 run backup.gcsls -- --now` | Give it an argument that looks like an option |
| `gcsl2 run -e '1 + 2'` | Run the text itself |
| `gcsl2 run -` | Run a program from standard input |

A string is printed with its quotes, because the value is shown as you'd write it in a program. `{}` isn't printed, so a
script that only does things ends quietly.

`--library-trace` shows more of the way to an error, including the steps inside GCSL's own \library.

The command ends with status 0, or with 1 if there was an error. A script can [choose its
own](~gcsl/scripts/arguments-and-input#end-with-a-status). A warning doesn't change the status.

## `gcsl2 check`

Finds mistakes without running anything:

```sh
gcsl2 check .
gcsl2 check tools/backup.gcsls
```

Give it a folder of [a project](~gcsl/projects/split-a-project-into-files) and it checks all of the project. Give it a
script and it checks that, with what it imports. It prints nothing when all is well. The status is 1 if there was an
error.

## For both

| Option | What it does |
| --- | --- |
| `--color always`, `--color never` | Whether messages have colours. Normally they do in a terminal |
| `NO_COLOR` | Set this environment variable to anything to turn colours off |
| `GCSL_LIBRARIES` | Folders with [libraries](~gcsl/projects/use-a-library), with colons between them |

## Files

| Name | What it is |
| --- | --- |
| `name.gcsls` | A script, which stands alone |
| `name.gcsl` | Part of a project, if there's a `mod.gcsl` in its folder or one above. Otherwise it stands alone |
| `mod.gcsl` | Marks the top of a project. It may be empty |
| `.gcsl/libraries` | Where a project keeps the libraries that it uses |

To run a script by its name, put this in its first line and make it executable:

```sh
#!/usr/bin/env -S gcsl2 run
```

## See what a value is

`debug` prints a value to standard error and gives it back, so you can put it around part of an expression. It works
anywhere, even in a function that isn't [ordered](~gcsl/when-code-runs/ordered-code):

```gcsl
fn weeks(days: Int) { debug(days, label = "days") // 7 }

weeks(30)
```

```text result
days: 30
4
```

It prints when that value is worked out, which may be [later than you
expect](~gcsl/when-code-runs/values-wait-until-needed), or never.

## In your editor

`gcsl2 lsp` is a language server. It talks to an editor over standard input and output, and gives you:

- mistakes and warnings as you type, and fixes that you can accept,
- names to complete, after a dot, in a call, or anywhere else,
- the type and the comment of whatever you point at,
- a jump to where something is written, to its type, and to a trait's implementations,
- a search for names, in the file or in the whole project.

Tell your editor to start `gcsl2 lsp` for files that end in `.gcsl` and `.gcsls`. If it asks how to find the top of a
project, that's the folder with `mod.gcsl`.

For colours in an editor that uses Tree-sitter, there's a grammar in the repository, in `editors/tree-sitter-gcsl2`,
with queries for highlighting and indenting.

### Clackatoo

Make a folder for the language in `~/.local/share/clackatoo/languages`, with this in its `language.toml`:

```toml
grammar = "gcsl2"
extensions = ["gcsl", "gcsls"]
server = ["gcsl2", "lsp"]
roots = ["mod.gcsl"]
```

Beside it go `grammar.wasm`, `highlights.scm` and `indents.scm`. The last two are in the grammar's `queries` folder. Run
`tree-sitter build --wasm --output grammar.wasm .` in the grammar's folder to make the first.
