---
title: Reading and Writing Streams
type: concept
description: How to read text and bytes, consume a stream, and choose where
  to write.
related:
  - gcsl2/language/bytes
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

## Binary data

Use `handle.readBytes(count)` to read up to `count` bytes without decoding
text. It waits for that many bytes or the end of input. It gives the
remaining bytes on a short final read and empty `Bytes` at the end.
A count of zero consumes nothing. A negative count or a count above
`2^63 - 1` throws `Error::InvalidArgument`.

```gcsl
import "io"

let header = io.stdin.readBytes(4)
io.stdout.writeBytes(header)
```

Text and byte reads use the same position. A byte read can stop inside a
UTF-8 character. Finish reading its bytes before switching back to text.
`writeBytes(bytes)` writes the bytes unchanged, including any zeros.

## Handle lifetime

Use `handle.isTerminal()` to check whether the handle refers to a
terminal. `handle.flush()` flushes pending output. `handle.close()` closes
the handle for every reader and writer sharing it. Closing it again has
no effect.
