---
title: Paths and streams
type: reference
description: Take a path apart or put one together, and read or write a piece at a time.
---

## Paths

A `Path` from `"path"` is a file's name and nothing more. It never looks at the disk:

```gcsl
import Path from "path"

let photo = Path("Pictures") / "2025" / "snow.jpg"

[photo.name(), photo.stem(), photo.extension()]
```

```gcsl result
["snow.jpg", "snow", "jpg"]
```

`/` joins a path and a relative one. A `File` or a `Dir` gives its path with `path()`, and a path works wherever a
string does, so `File(photo)` goes back.

| Method | For `Path("Pictures/2025/snow.jpg")` |
| --- | --- |
| `name()` | `"snow.jpg"` |
| `stem()`, `extension()` | `"snow"` and `"jpg"`. Without an extension, `none` |
| `parent()` | `Path("Pictures/2025")`. For a bare name or `/`, `none` |
| `parts()` | `["Pictures", "2025", "snow.jpg"]` |
| `withName("rain.jpg")` | `Path("Pictures/2025/rain.jpg")` |
| `withExtension("png")` | `Path("Pictures/2025/snow.png")` |
| `startsWith("Pictures")` | `true`. It compares whole names, so `"Pic"` gives `false` |
| `relativeTo("Pictures")` | `Path("2025/snow.jpg")`. An error if it isn't inside |
| `isAbsolute()` | `false`, because it doesn't begin with `/` |
| `normalize()` | Takes out `.`, `..` and extra slashes. It doesn't know about links |

## Standard input and output

`stdin`, `stdout` and `stderr` from `"io"` are open from the start. [Arguments and
input](~gcsl/scripts/arguments-and-input) shows how to use them.

## Open files

`File.open` gives the same \kind of thing for a file. It suits one that is too large to read at once, or that you write
to over some time:

```gcsl
import File from "fs"

let log = File("backup.log")

{
    let out = log.open("write")
    defer out.close()
    for name in ["beach.jpg", "snow.jpg"] { out.write("copied {name}\n") }
}

let input = log.open("read")
defer input.close()
for line in input.lines() { line.upper() }
```

```gcsl result
["COPIED BEACH.JPG", "COPIED SNOW.JPG"]
```

| Method | What it does |
| --- | --- |
| `readLine()` | The next line, or `none` at the end |
| `read()` | Everything that's left, as text |
| `readBytes(count)` | Up to `count` bytes. Empty at the end |
| `lines()` | A stream of lines |
| `write(text)`, `writeBytes(bytes)` | Write |
| `flush()` | Send on anything that is waiting |
| `close()` | Close it. Doing it twice does no harm |
| `isTerminal()` | Whether somebody is sitting at the other end |

Reading is ordered, and each read goes on from where the last one stopped.

## Streams

`lines()` gives a **stream**, or in a type, a `Stream<String>`: something that you take from in order, once. A `for`
loop goes through what's left of it. It also has `next()`, `take(count)`, `toList()` and `each(body)`, and not the rest
of the [list methods](~gcsl/built-in-methods/lists). Use `toList()` to get those.

## Take any writer or reader

`Writer` and `Reader` from `"io"` are [traits](~gcsl/reusable-code/traits). A function that takes a `Writer` works with
an open file, with `stdout`, or with something of yours:

```gcsl
import Writer from "io"
import "io"

type Indented = distinct { to: Writer }
impl Writer for Indented { fn write(text: String) -> {} { this.to.write("  " + text) } }

print("copied", to = Indented{ to = io.stdout })
```

```text result
  copied
```

A `Writer` has `write(text)`, and a `Reader` has `read()` and `readLine()`. `exec` takes them too, for a command's
[input and output](~gcsl/scripts/run-a-command#all-the-options).
