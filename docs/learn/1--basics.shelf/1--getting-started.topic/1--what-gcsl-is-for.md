---
title: What GCSL is for
type: concept
description: What GCSL is, what it does differently from a settings file or a script, and when something simpler is enough.
---

GCSL is a language for describing things and for writing scripts. A file can be nothing but settings. It can also work
some of them out, check them, and act on them.

This one describes two backups:

```gcsl title="backups.gcsls"
let home = "/home/ada"

photos = { from = "{home}/Pictures"; keep = 30 }
music = { from = "{home}/Music"; keep = 7 }
```

```gcsl result wrap
{ photos = { from = "/home/ada/Pictures"; keep = 30 }; music = { from = "/home/ada/Music"; keep = 7 } }
```

## The problem

Settings often begin as a plain file of names and values, and then they grow. The same folder is written in nine places.
Somebody adds a way to fill in parts of the text, then a way to repeat a section, and the file is now a program in a
language that nobody designed. Meanwhile:

- A misspelt name is ignored, and you find out when the backup you wanted isn't there.
- A number arrives as text, and only one of the programs that read it minds.

The other way is to write the settings as a program from the start. Now they can do anything at all, and to read one of
them you have to run everything.

## What GCSL does

**A file is a value.** Running a file gives you what it describes. There is nothing to print or export.

**It's a whole language.** It has functions, loops, types and modules, so nothing has to be written twice.

**Mistakes are found before anything runs.** GCSL works out the type of everything in the file, and you rarely have to
write one. A misspelt name or a number where text belongs is reported with the line it's on.

**Nothing is worked out until it's needed.** A file can describe thousands of things. Asking for one of them costs only
what that one uses.

**Describing is kept apart from doing.** A function that writes a file, runs a command or prints a line has `->` in its
first line. A function without it can't do any of those, so you can tell what is safe to call by looking.

**Another program can read it.** A build tool, say, can load your file, find the builds and tests that you wrote in it,
and run them. If you're writing such a tool, see [Embedding](~gcsl/embedding).

## When to use something else

- **A few settings that never repeat.** JSON or TOML is enough, and more programs read them. GCSL can [read and write
  both](~gcsl/scripts/json-and-toml).
- **Heavy computing.** GCSL is interpreted. Use a compiled language, and let GCSL start it.
- **Servers and windows.** There is no library for networks or for user interfaces.

## Before you depend on it

GCSL hasn't been released yet. You build it from [a copy of its repository](~gcsl/getting-started/install-it), and the
language can still change.
