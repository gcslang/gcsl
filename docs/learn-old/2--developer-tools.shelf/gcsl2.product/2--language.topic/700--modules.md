---
title: Modules
type: concept
description: How GCSL 2 groups files into modules with a marker file, how
  the files of a directory share one scope, what each file can see, how
  `let` keeps a name to its file, and when a module's code is checked and
  run.
related:
  - gcsl2/language/imports-and-exports
  - gcsl2/getting-started/laying-out-a-project
  - gcsl2/getting-started/running-programs
---

A module is a directory that holds a marker file, with everything beneath
it. The files of each of its directories share one scope, so they can use
each other's names without importing anything. A directory imports the
directories it needs from elsewhere in the module, and other modules, with
[`import`](~gcsl2/language/imports-and-exports).

## The marker file

The marker file is named `mod.gcsl` or `MOD.gcsl`. Its directory is the
module's top. The two spellings let the marker match the files around it.
A program that embeds GCSL can add extensions of its own, and then
`mod.jig` or `MOD.jig` marks a module for it too.

The marker is an ordinary file of the top directory: its declarations are
part of that directory's scope, like any other file's. It can be empty. A
directory holds one marker; two, in either spelling, are an error.

A directory inside a module is a submodule. It can't be used on its own,
because its files see the directories above it. A directory inside a
module that holds its own marker file is a module of its own: a separate
tree, which sees nothing of the module around it.

## One scope per directory

The `.gcsl` files of one directory are merged into one scope. Each file
sees every name the others declare, in any order:

```text
proj/
├── mod.gcsl
├── sizes.gcsl
└── window.gcsl
```

In `proj/sizes.gcsl`:

```gcsl
width = 1920
fn double(n: Int): Int { n * 2 }
```

In `proj/window.gcsl`:

```gcsl
height = 1080
pixels = double(width) * height
```

`window.gcsl` reads `width` and calls `double` from `sizes.gcsl`. Running
it gives its own fields:

```text
{ height = 1080; pixels = 4147200 }
```

Within one file, a value can only use the values declared above it, as in
any block. Across files, each value is checked after the values it uses, so
the order of the files doesn't matter. Two values in different files that
each need the other are an error, as they are in one file.

Two files of a directory that declare the same name are an error that
shows both:

```text
error: the field `width` is declared in two files of this directory
  ╭▸ proj/window.gcsl:3:1
  │
3 │ width = 1280
  │ ━━━━━
  │
  ⸬  proj/sizes.gcsl:1:1
  │
1 │ width = 1920
  │ ───── also declared here
  │
  ╰ note: the files of a directory share one scope, so each name can be declared in only one of them
```

## What a file can see

A file in a module sees:

- every public name its own directory's files declare;
- the names of each directory above it, up to the top of its module, where
  the nearest declaration of a name wins;
- the [prelude](~gcsl2/language/the-prelude);
- what it imports.

A directory doesn't see the directories below it: it imports them. A
module sees nothing above its own top, even when it is inside another
module.

## Private names

`let` makes a declaration at the top level of a file private to that file:
`let x`, `let fn`, and `let type`. Everything else at the top level is
public. An import is private to its file too.

```gcsl
let fn shout(text: String): String { "{text}!" }
greeting = shout("hello")
```

Another file of the directory sees `greeting`, but not `shout`. Two files
can each have a private name of their own with one spelling. A private
name in one file and a public name of the same spelling in another are an
error, because the private one would hide the public one in its file.

A value declared at the top level of a file changes only in that file:
another file can't assign to it, because the files read each other's
values in any order.

## Files that stand alone

Merging a directory's files is something a module turns on. A `.gcsl` file
in no module stands alone, so unrelated programs in one directory don't
share a scope.

A `.gcsls` file is a script. It stands alone wherever it is: it adds no
names to its directory, and sees none of its directory's names or those of
the directories above. A script inside a module imports what it needs from
it, and its unquoted paths start at the module's top.

| File | What it sees |
|---|---|
| `.gcsl` inside a module | Its directory's scope, and the directories above |
| `.gcsl` inside no module | Its own names |
| `.gcsls` anywhere | Its own names |

Running a file gives that file's own value, not its directory's: an object
of the fields it declares, or, if it declares none, its last expression.
See [Running Programs](~gcsl2/getting-started/running-programs).

## When code is checked and run

Running a file reads that file, its module's directories above it, and
what its imports reach, and nothing else. A module of hundreds of
directories costs only the ones the file needs.

A directory's code is checked when something first needs it: the file's
own directory, then any directory one of whose names is used. A directory
whose names nothing uses is never checked, so a mistake in it isn't
reported until something uses it.

Values stay lazy across files and directories. A value of another
directory is computed when it is first needed, and at most once, however
many files read it.

## When a file runs

The file is the unit for effects. A file's top-level effects, its ordered
statements, `let`s and fields, run at most once, before the effects of any
file that mentions it. A file mentions another when it uses a name the
other declares at its top level, including a type such as `Box<Int>`.
Importing a directory mentions every file in it.

The file you run mentions what it needs, those files mention what they
need, and so on. Each file runs its effects before the files that mention
it. The file you run performs its own effects last. A file that nothing
mentions doesn't run, even in the same directory.

In a module with these two files:

```gcsl
# lib/setup.gcsl
fn check(name: String) -> Int { throw "{name} is missing" }
let _found = check("compiler")
compiler = "cc"

# main.gcsls
import lib
command = lib.compiler
```

Running `main.gcsls` fails with `compiler is missing`: the effect at the
top level of `lib/setup.gcsl` runs before `main.gcsls` gives its value.

Effects belong in definitions. An effect at the top level of a file that
another file mentions is warned about, and two files with effects at their
top level that mention each other, directly or through other files, are an
error: neither could run first.

## Dotted declarations

A declaration whose name has dots declares a field of nested objects:

```gcsl
dev.peios.installerd = "hello"
dev.peios.kernel = "there"
```

These declare `dev`, an object:

```text
{ dev = { peios = { installerd = "hello"; kernel = "there" } } }
```

Declarations that share a first name merge, within a file and across the
files of a directory, so each file can add its own parts. A definition or
a type can be declared the same way, as in `fn dev.peios.build() { … }`,
and a type declared in parts is named through them, as `dev.peios.Version`.
A definition declared in parts is a plain function: it is called on no
object.

The object is made from the parts once its last part is declared, so code
before that can't use it. A name declared both whole, as in `dev = { … }`,
and in parts is an error.

Each dot adds a level of object nesting. If a generated declaration is
too deep to check, shorten the path or split the data into smaller objects.
