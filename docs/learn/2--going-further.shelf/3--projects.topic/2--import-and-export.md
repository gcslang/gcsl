---
title: Import and export
type: how-to
description: Use names from another folder of your project, and pass on what you imported.
---

You import a folder, not a file. The path starts at the top of the project, where `mod.gcsl` is, whichever file you
write it in.

```gcsl title="mod.gcsl"
home = "/home/ada"
```

```gcsl title="libs/text/title.gcsl"
separator = " / "
fn title(name: String) { name.upper() }
```

```gcsl title="photos/plan.gcsl"
import libs/text

label = text.title("photos")
from = "{home}/Pictures"
```

```console
$ gcsl2 run photos/plan.gcsl
{ label = "PHOTOS"; from = "/home/ada/Pictures" }
```

`text` stands for the whole folder, with all of its names that aren't private.

## Other ways to write it

| Written | What you can use |
| --- | --- |
| `import libs/text` | `text.title` |
| `import libs/text as words` | `words.title` |
| `import title from libs/text` | `title` |
| `import title as heading, separator from libs/text` | `heading` and `separator` |
| `import * from libs/text` | Every name in the folder |

Prefer the first ones. Somebody who reads `text.title` can see where it comes from.

An import counts only for the file it's in. It can also go inside a block, and then it's only for that block.

An imported folder is an object, so you can also pass it to a function or go through its fields. Types come along too,
as in `text.Style`.

## Import a single file

A path in quotes that starts with `./` or `../` begins at the file that you're writing in, and can name a file:

```gcsl title="tools/names.gcsls"
folders = ["Pictures", "Music"]
```

```gcsl title="tools/list.gcsls"
import "./names.gcsls"

for folder in names.folders { print(folder) }
```

```console
$ gcsl2 run tools/list.gcsls
Pictures
Music
```

This works without a `mod.gcsl`, so it's how two scripts share something.

## Pass on what you import

`export` imports something and makes it one of your own folder's names. Use it to give a project a front door:

```gcsl title="libs/all.gcsl"
export libs/text
export title from libs/text
```

```gcsl title="photos/heading.gcsl"
import libs

heading = libs.title("photos") + libs.text.separator
```

```console
$ gcsl2 run photos/heading.gcsl
{ heading = "PHOTOS / " }
```

Whoever uses `libs` doesn't need to know how it's arranged inside.

## What importing runs

Nothing in a folder is worked out until you use it. The exception is [ordered code](~gcsl/when-code-runs/ordered-code)
at the top of a file, such as a `print` that isn't in a function. That runs once, before the file that uses it, and GCSL
warns you about it. Keep it in functions, and importing something is always safe.
