---
title: Split a project into files
type: how-to
description: Turn a folder into a module, share names between its files, and keep some of them private.
---

A script that ends in `.gcsls` stands alone. When a project gets too big for one file, make its folder a **module**
instead: put a file called `mod.gcsl` in it, and end the other files' names in `.gcsl`.

```tree
backups/
├── mod.gcsl
├── settings.gcsl
├── libs/
│   └── text/
│       └── title.gcsl
└── photos/
    └── plan.gcsl
```

`mod.gcsl` marks the top of the project. It can be empty, or hold code like any other file.

## Files in one folder share their names

Two files in the same folder can use each other's names, in either direction, with nothing to import:

```gcsl title="mod.gcsl"
home = "/home/ada"
copies = 2
```

```gcsl title="settings.gcsl"
disk = "/mnt/backup"
summary = "{copies} copies of {home} on {disk}"
```

```console
$ gcsl2 run settings.gcsl
{ disk = "/mnt/backup"; summary = "2 copies of /home/ada on /mnt/backup" }
```

You get the fields of the file that you ran, and not those of the whole folder.

So how you divide a folder into files is up to you, and you can move code between them without changing it. A name can
be declared in only one of them.

## Folders inside see the ones around them

A file also sees the names in every folder above it, up to the one with `mod.gcsl`:

```gcsl title="photos/plan.gcsl"
from = "{home}/Pictures"
to = "{disk}/pictures"
```

```console
$ gcsl2 run photos/plan.gcsl
{ from = "/home/ada/Pictures"; to = "/mnt/backup/pictures" }
```

It doesn't work the other way. To use something from a folder that isn't above you, [import
it](~gcsl/projects/import-and-export).

## Keep a name to one file

With `let` in front, a name at the top of a file is private to that file:

```gcsl title="libs/text/title.gcsl"
let fn first(name: String) { name[0..1].upper() }

fn title(name: String) { first(name) + name[1..] }
```

Another file in `libs/text` can call `title`, and has no idea that there's a `first`.

## Scripts in a project

A `.gcsls` file stands alone even inside a module. It sees none of the names around it, and adds none. That makes it the
right thing for a tool that belongs to the project without being part of it. It can still import from the project.

## Check it all

`gcsl2 run` reads only the files that the one you're running needs, so a mistake elsewhere stays hidden. To check the
whole project, give `check` its folder:

```console
$ gcsl2 check .
```

It prints nothing if all is well.
