---
title: Imports and Exports
type: reference
description: The forms of GCSL 2's import and export statements, how
  unquoted and quoted paths name a directory, a file or another module,
  what each form binds, and how the gcsl2 command finds other modules.
related:
  - gcsl2/language/modules
  - gcsl2/getting-started/laying-out-a-project
---

`import` brings a directory, or names it declares, into a file. `export`
does the same, and also shares what it imports. See
[Modules](~gcsl2/language/modules) for what a module is and what each file
sees without importing anything.

## Forms

| Statement | Binds |
|---|---|
| `import libs/helpers` | `helpers`, the directory |
| `import libs/helpers as h` | `h`, the directory |
| `import join from libs/helpers` | `join`, a name the directory declares |
| `import join, split as cut from libs/helpers` | `join` and `cut` |
| `import * from libs/helpers` | every name the directory declares |
| `import pkgs/net.busybox.busybox` | `net.busybox.busybox`, a dotted name |

Every form can be written with `export` in place of `import`.

- An import is private to its file. Other files of its directory don't see
  what it binds.
- An import can be written in any block, and binds only in that block.
- A name taken from a directory can be a value, a function or a type:
  types and values share one namespace.
- `import *` takes every name the directory declares publicly. A name the
  importing directory declares itself hides one taken this way.
- A name taken by name, or a directory bound by an import, that another
  file of the importing directory declares publicly, is an error: the
  import would hide that name in its file.

## Missing dependencies

An import that binds a private name can refer to a dependency the host
has yet to fetch. For example, a host can read the list in this marker
file before it has a copy of `tools/build`.

```gcsl
import "tools/build" as build
dependencies = ["tools/build"]
```

If any checked code reads `build`, even in a function that never runs,
the checker reports the missing module at the import. The same rule
applies to names imported with `from`, including types. A local binding
that hides the imported name doesn't count as a read.

An `export`, an `import *`, or an import that builds a dotted name needs
the target when it declares its names. The loader also reports invalid
paths, missing module markers, and conflicting host mappings straight away.
An import that resolves still brings the directory's implementations into
scope and orders its effects.

## What an import gives

Importing a directory gives the names its own files declare publicly: not
those declared with `let`, and not those of the directories below it. A
directory offers names of the directories below it with `export`.

An imported directory's names are read through it, as in `helpers.join`,
and its types are named through it, as in `helpers.Version` or
`helpers.Toolchain::C`. Used as a value, an imported directory is an object
of its fields:

```gcsl
import libs/helpers
helpers.join(["a", "b"], ", ")
```

If an imported [type takes types](~gcsl2/language/declaring-types#types-that-take-types),
give its arguments after its name. For example, if `util` declares
`type Pair<T> = distinct { left: T; right: T }`, you can use
`util.Pair<Int>` as a type or make a pair with
`util.Pair<Int>{ left = 1; right = 2 }`. The same rule applies when a
directory exports a type from another directory.

A function an imported directory declares reads that directory's fields,
however it's reached: read through the import, as `helpers.join` or a name
taken from it, or through the directory's object, and wherever it's put
afterward. Put in another object, it doesn't read that object's fields,
as a [function in an object](~gcsl2/language/objects) read from one stays
bound to it. A spread of the directory's object, `{ ...helpers; sep =
"-" }`, copies its functions as a spread of any object does, and they read
the copy's fields.

Importing a directory below the top of its module also loads the
directories above it, since its files see their names. The importer still
gets only the directory's own names.

Paths that lead to one directory give one thing, however they are written:
its values are computed at most once, and its types are the same types.

An import also brings into scope the directory's `impl`s that are not
written with their type or trait, and the members of enums that the
directory declares outside the enum's own directory. See
[Traits and Methods](~gcsl2/language/traits-and-methods).

## Unquoted paths

An unquoted path names a directory of the importing file's module. It
starts at the top of the module, the directory with the marker file, and
separates its segments with `/`.

- A segment is exactly a directory's name. A dot is part of a name, so
  `pkgs/net.busybox.busybox` names one directory, `net.busybox.busybox`,
  inside `pkgs`.
- A name with characters a GCSL name can't hold goes in backticks, as in
  ``libs/`rust 1.83` ``.
- A path can lead into a module nested inside this one, as `libs/ppk` does
  when `libs/ppk` holds its own marker file. The nested module stays
  sealed: its own code sees only its own tree, and its own unquoted paths
  start at its own top.
- A file in no module can't use an unquoted path.

An import with no `as` binds the path's last segment. A last segment with
dots binds a dotted name, as a [dotted
declaration](~gcsl2/language/modules) does:

```gcsl
import pkgs/net.busybox.busybox
net.busybox.busybox.version
```

A path written with dots between directories, as older GCSL wrote them, is
reported with a fix:

```text
error: there is no directory `lib.helpers` in this module
  ╭▸ main.gcsl:1:8
  │
1 │ import lib.helpers
  │        ━━━━━━━━━━━
  │
  ╰ note: a path's directories are separated by `/`; a dot is part of a directory's name
help: to name `lib/helpers`, use `/`
  ╭╴
1 - import lib.helpers
1 + import lib/helpers
  ╰╴
```

## Quoted paths

A quoted path that starts with `./` or `../` names a place on disk,
relative to the importing file's directory:

- A directory in a module, as in `import "../tools/gen"`.
- A file, as in `import "./util.gcsl"`, which then stands alone, and binds
  its name without its extension: `util`.

Any other quoted path names another module, as in `import * from
"github.com/gcslib/ppk"`. It can go on to name a directory inside that
module: `"github.com/gcslib/cargo/output"`. A quoted path can't interpolate.

### How the gcsl2 command finds a module

This is a proposal until the interface programs use to embed GCSL is
designed. `gcsl2 run` looks for a module that a quoted path names in two
places, in order:

1. Each directory that the `GCSL_LIBRARIES` environment variable lists,
   separated as `PATH` separates directories, as a directory named by the
   path: `"github.com/gcslib/ppk"` is
   `<directory>/github.com/gcslib/ppk`.
2. The `.gcsl/libraries/` directory at the top of the importing module.

The directory found must hold a marker file. The longest start of the path
that names a module is the module, and the rest names a directory inside
it.

A program that embeds GCSL supplies other modules itself.

## Exports

`export` has every form `import` has. It imports, and also shares what it
imports, as a public declaration would: with the files of its directory,
the directories below it, and the directory's importers. What it shares is
a field of the directory's object.

```gcsl
version = "1.0"
export pkgs/zlib
export label from libs/helpers
```

Here every directory of the module sees `zlib` and `label`, and a module
that imports this directory reads them as its fields. A directory can
export directories below it whose files read its own names. If `label` is
a function that reads a field of `libs/helpers`, it reads that field
whether it's read through the import or through this directory's object.

A directory's object can't hold itself. A directory that exports itself by
name, as `export lib/deep` written in `lib/deep` does, would make a field
of its object that is the object again. So would two directories that
export each other by name. Either is reported, at the `export`, when the
object is first needed:

```text
error: `lib/deep` is used as a value while its object is being made
  ╭▸ lib/deep/a.gcsl:1:8
  │
1 │ export lib/deep
  │        ━━━━━━━━
  │
  ╰ note: a directory's object holds what its `export`s share, and this would make it hold itself, directly or through other directories
```

`export * from` the directory itself adds nothing, since the directory
shares those names already, and is warned about:

```text
warning: this exports what its own directory shares, which it shares already
  ╭▸ lib/deep/a.gcsl:1:15
  │
1 │ export * from lib/deep
  │               ━━━━━━━━
  │
  ├ note: `export *` adds what another directory shares to this one's
  ╰ help: remove it
```

Two directories can each `export *` from the other, and then share each
other's names.

A mistake in an `export`, such as a name the directory it names doesn't
share, is reported once, when the directory's object is first made,
however many places read the object.

## Not yet available

- Importing many directories at once, as in `import pkgs/*`.
- Importing a kind's definitions, as in `import build@zlib from …`, and
  every member of an enum, as in `import Toolchain::* from …`.
