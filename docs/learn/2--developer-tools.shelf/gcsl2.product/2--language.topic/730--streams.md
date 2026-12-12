---
title: Reading and Writing Text
type: concept
description: How to read a line, consume a stream, and choose where to write.
related:
  - gcsl2/language/extern-declarations
  - gcsl2/language/when-values-are-computed
---

Import `"io"` to use the three standard handles. For example, this script
copies the first two lines of its input to standard output.

```gcsl
import "io"

let lines = io.stdin.lines()
for line in lines.take(2) {
    print(line, to = io.stdout)
}
```

`lines()` creates a `Stream<String>` without reading anything. Each call
to `next()` reads one line, strips its line ending and gives `none` at
the end. A blank line gives `""`. The handle and all its streams share
one position. Calling `io.stdin.read()` after the example gives the
remaining text, with its line endings intact.

Pulling items is ordered. A `for` loop that breaks leaves the next item
for the next reader. `each(body)` runs a function on every remaining
item. `take(count)` collects at most that many items. `toList()` collects
all remaining items. Both give lists.

`io.Reader` requires `read()` and `readLine()`. `io.Writer` requires
`write(text)`. A handle implements both traits, but a particular handle
can be open for only one direction. Reading from `io.stdout`, for
example, throws `Error::Io`. Invalid UTF-8 throws `Error::NotText` with
the input name in `path` and the first invalid byte's offset in
`position`.

Use `handle.isTerminal()` to check whether the handle refers to a
terminal. `handle.flush()` flushes pending output. `handle.close()` closes
the handle for every reader and writer sharing it. Closing it again has
no effect.
