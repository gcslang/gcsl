---
title: Built-in errors
type: reference
description: Every error that GCSL and its own modules throw, what causes it, and what it holds.
---

[Throw and catch](~gcsl/errors/throw-and-catch) shows how to catch these. An error's fields are read with a dot, as in
`err.path`, once you've matched it by name. `err.message()` gives any error as a sentence.

## From the language

You can name these anywhere:

| Error | Thrown when | Fields |
| --- | --- | --- |
| `Error::Message` | You write `throw "some text"` | None. The error is the text |
| `Error::Assertion` | An `assert` is false | `condition`, `parts`, `detail`, `report` |
| `Error::IndexOutOfRange` | `list[9]` isn't there | `index`, `length`, `sequence` |
| `Error::SliceOutOfRange` | `list[1..9]` goes past the end | `range`, `length`, `sequence` |
| `Error::KeyNotFound` | `object["x"]` isn't there | `key` |
| `Error::DuplicateKey` | An object would get the same computed key twice | `key` |
| `Error::PatternLength` | `let [a, b] = list` gets a list of another length | `wanted`, `atLeast`, `length` |
| `Error::DivisionByZero` | You divide by zero | |
| `Error::NegativeExponent` | You raise an `Int` to a negative power | |
| `Error::NotFinite` | A `Float` would be too large | `reason` |
| `Error::Domain` | A calculation has no answer, like the square root of -1 | `operation`, `value` |
| `Error::Parse` | Text isn't a number, a time or whatever was wanted | `text`, `expected` |
| `Error::InvalidArgument` | A method can't use what you gave it | `parameter`, `reason` |
| `Error::NotText` | Bytes aren't UTF-8 text | `position`, `path` |
| `Error::Pattern` | A regular expression is wrong | `pattern`, `reason` |
| `Error::DependsOnItself` | Working out a value needs that same value | |
| `Error::EqualityLoop` | An `equalBy` leads back to the value it's for | `name` |
| `Error::WrongThis` | A method gets a value of the wrong type for `This` | `method`, `expected` |

## From the modules

To name one of these, import its module, or anything from it. Even if you only use `exec` from `"process"`, its errors
belong to `"fs"`.

| Error | Import | Thrown when | Fields |
| --- | --- | --- | --- |
| `Error::Io` | `"io"` | Reading or writing goes wrong in some other way | `path`, `reason` |
| `Error::NotFound` | `"fs"` | There's nothing at a path | `path` |
| `Error::AlreadyExists` | `"fs"` | A copy or a move would replace something | `path` |
| `Error::PermissionDenied` | `"fs"` | You aren't allowed to | `path` |
| `Error::WrongKind` | `"fs"` | There's a folder where a file is wanted, or the reverse | `path`, `expected` |
| `Error::NotEmpty` | `"fs"` | You remove a folder that has something in it | `path` |
| `Error::ExecFailed` | `"fs"` | A command ends with a status other than 0 | `command`, `status`, `stdout`, `stderr` |
| `Error::CommandNotFound` | `"fs"` | There's no such program | `command` |
| `Error::Timeout` | `"fs"` | A command takes longer than its `timeout` | `command`, `after` |
| `Error::Syntax` | `"data"` | A document isn't valid JSON or TOML | `format`, `line`, `column`, `reason` |
| `Error::Mismatch` | `"data"` | A document doesn't have the shape you asked for | `path`, `expected`, `found` |
| `Error::NotData` | `"data"` | A value can't be written as JSON or TOML | `path`, `found` |
| `Error::MergeConflict` | `"artifact"` | Two directories have different files under one name | `path` |
| `Error::SaveConflict` | `"artifact"` | A file changed on disk since you read it | `path` |

## What can't be caught

These stop the program, whatever `try` they're in:

- `abort "message"`.
- `exit` from `"process"`, which isn't an error at all.
- Functions that call each other more than [100,000 deep](~gcsl/limits).
