---
title: Use a library
type: how-to
description: Put somebody else's module where gcsl2 can find it, and import it by name.
---

A library is a module that lives outside your project. You import it by its name, in quotes:

```gcsl title="project/labels.gcsl"
import "github.com/ada/words"

label = words.plural("photo")
```

GCSL doesn't download anything. You put the library's folder where the `gcsl2` command looks, under a path that is the
same as its name.

## Inside one project

Put it in `.gcsl/libraries` at the top of the project:

```tree
project/
├── mod.gcsl
├── labels.gcsl
└── .gcsl/
    └── libraries/
        └── github.com/
            └── ada/
                └── words/
                    └── mod.gcsl
```

```gcsl title="project/mod.gcsl" fold
home = "/home/ada"
```

```gcsl title="project/.gcsl/libraries/github.com/ada/words/mod.gcsl" fold
fn plural(word: String) { word + "s" }
```

```console
$ gcsl2 run project/labels.gcsl
{ label = "photos" }
```

## For all of your projects

List folders that hold libraries in the `GCSL_LIBRARIES` environment variable, with a colon between them. They're
searched before the project's own:

```console
$ export GCSL_LIBRARIES=~/gcsl
```

The library above would then be in `~/gcsl/github.com/ada/words`. This is also the only way for a script that isn't part
of a project.

## What you can import

**The library's own top folder.** Naming a folder further in, as in `"github.com/ada/words/plurals"`, is an error for
now. A library has to [export](~gcsl/projects/import-and-export) whatever others should use.

**Not the other way round.** A library sees nothing of the project that uses it. Pass it what it needs.

> [!NOTE] This part may change
> Where `gcsl2` looks for libraries is provisional. A program that embeds GCSL decides for itself, so a build tool may
> have another way to get them.
