---
title: TOML
type: reference
description: How to read a TOML document into a declared type, handle
  timestamps, and write an object as TOML.
related:
  - gcsl2/language/json
  - gcsl2/language/time
  - gcsl2/language/errors
---

Import `"toml"` to read and write TOML documents. Both operations work
without a host. Reading a file is a separate step.

## Read a document

`toml.parse(text)` gives a `Data` value. A table becomes an object,
an array becomes a list, and an array of tables becomes a list of
objects. An empty document gives an empty object.

Pass `into` to check a document against a type and give the result
that type.

```gcsl
import "toml"

type Build = { jobs: Int; targets: List<String>; cache: String? }
let text = r"""
jobs = 4
targets = ["kernel", "tools"]
"""
let build = toml.parse(text, into = Build)
assert build.targets[1] == "tools"
assert build.cache == none
```

The reader checks fields, unions, and constructors in the same way as
the JSON reader. A missing field that allows `none` gets that value.
Extra fields are an error unless you pass `allowExtra = true` to
discard them. Integers must fit in a signed 64-bit integer. Floating-point
numbers must be finite.

### Dates and times

A timestamp with a UTC offset gives an `Instant`. A local date, local
time, or local date and time gives a `String`. The reader never assumes
a time zone.

```gcsl
import "toml"
import Instant from "time"

type Event = { at: Instant; day: String }
let text = "at = 1970-01-01T01:00:00+01:00\nday = 1970-01-01"
let event = toml.parse(text, into = Event)
assert event.at == Instant.fromUnix(0)
assert event.day == "1970-01-01"
```

## Write a document

`toml.write(value)` gives TOML text. The top level must be an object.
The writer uses `ToData` from `"data"`, including for items inside a
list or object. It writes an `Instant` as a quoted UTC timestamp, which
reads back as a `String`. TOML has no value for `none`. Leave out the
field when there is no value to write.

```gcsl
import "toml"

let config = { jobs = 4; compiler = { name = "clang" } }
let text = toml.write(config)
assert toml.parse(text) == config
```

## Find an error

Import `"data"` to name the error types. `Error::Syntax` gives the
format, line, byte column, and reason. `Error::Mismatch` identifies the
field or item that failed to match its type. `Error::NotData` gives the
path of a value the writer cannot represent, such as `none` or a
callable. A path like `$.targets[1]` names the second target.
