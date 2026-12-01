---
title: Laying Out a Project
type: how-to
description: Lay out a GCSL 2 project as a module, with settings at its
  top, shared helpers in a directory of their own, a directory for each
  part, a script that reports on them, and another module it uses.
related:
  - gcsl2/language/modules
  - gcsl2/language/imports-and-exports
  - gcsl2/getting-started/running-programs
---

A project of more than one file is a module: a directory with a marker
file, whose directories group the project's parts. This page lays out a
small project that describes two packages, and runs each part. See
[Modules](~gcsl2/language/modules) for the rules it follows.

## Before you start

- The `gcsl2` command, built as
  [Running Programs](~gcsl2/getting-started/running-programs) describes.

## Make the module

Create the project's directory, and in it a marker file, `mod.gcsl`. Put
the settings the whole project shares in it:

```gcsl
version = "1.0"
prefix = "/usr"
```

Every file in the module sees `version` and `prefix`, because each
directory sees the names of the directories above it.

## Add shared helpers

Put code that several parts use in a directory of its own, such as
`libs/helpers`. Split it into files as suits you: the files of a directory
share one scope, so none of them imports another.

In `libs/helpers/text.gcsl`:

```gcsl
fn label(name: String): String { "{name}-{version}" }
```

In `libs/helpers/paths.gcsl`:

```gcsl
fn library(name: String): String { "{prefix}/lib/lib{name}.so" }
```

To keep a helper to one file, declare it with `let`, as in `let fn
check(…)`. Only that file sees it.

## Add the parts

Give each part a directory, and import what it uses. An unquoted path
starts at the module's top, wherever the importing file is.

In `pkgs/zlib/package.gcsl`:

```gcsl
import libs/helpers

name = "zlib"
label = helpers.label(name)
library = helpers.library("z")
```

In `pkgs/curl/package.gcsl`:

```gcsl
import libs/helpers
import pkgs/zlib

name = "curl"
label = helpers.label(name)
needs = [zlib.label]
```

The project now looks like this:

```text
build/
├── mod.gcsl
├── libs/
│   └── helpers/
│       ├── paths.gcsl
│       └── text.gcsl
└── pkgs/
    ├── curl/
    │   └── package.gcsl
    └── zlib/
        └── package.gcsl
```

## Run a part

Run a part's file. Its value is that file's own:

```sh
gcsl2 run build/pkgs/curl/package.gcsl
```

```text
{ name = "curl"; label = "curl-1.0"; needs = ["zlib-1.0"] }
```

Only the files the run needs are read: here `mod.gcsl`, the helpers, and
the two packages. The command finds the module's top from the file, so it
works from any directory.

## Add a script

A file with the `.gcsls` extension is a script. It stands alone, and
imports what it needs, so a tool that reports on the project doesn't add
names to the directory it is in. Create `tools/report.gcsls`:

```gcsl
import pkgs/zlib
import pkgs/curl

for package in [zlib, curl] { package.label }
```

```sh
gcsl2 run build/tools/report.gcsls
```

```text
["zlib-1.0", "curl-1.0"]
```

## Use another module

A quoted path that doesn't start with `./` or `../` names another module.
Put it in a directory that the `GCSL_LIBRARIES` environment variable lists,
or in `.gcsl/libraries/` at the top of the project, under the path that
names it. For example, a module named `github.com/gcslib/ppk` goes in
`.gcsl/libraries/github.com/gcslib/ppk/`, with its own `mod.gcsl`. Then
import it:

```gcsl
import * from "github.com/gcslib/ppk"
```

See [Imports and Exports](~gcsl2/language/imports-and-exports) for every
form an import takes.
