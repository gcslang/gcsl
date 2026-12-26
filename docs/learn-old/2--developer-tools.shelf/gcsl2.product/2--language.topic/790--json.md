---
title: JSON
type: reference
description: How to read JSON into a declared type, write values as JSON,
  and find a field that doesn't fit.
related:
  - gcsl2/language/types
  - gcsl2/language/errors
---

Import `"json"` to read or write a document. Neither operation needs a
host. File access is separate.

## Read a document

`json.parse(text)` gives a `Data` value. Import `Data` from `"data"`
to name that type. It includes `none`, booleans, numbers, strings,
lists of data, and objects with string keys and data values.

An integer token gives an `Int`, including integers beyond the precision
of a `Float`. A fraction or exponent gives a `Float`. JSON `null` gives
`none`. The reader accepts up to 128 nested arrays and objects.

Supply a type as `into` to check the document and give the result
that type.

```gcsl
import "json"

type Config = { name: String; jobs: Int; version: String? }
let text = r"""{"name":"compiler","jobs":4}"""
let config = json.parse(text, into = Config)
assert config.jobs == 4
assert config.version == none
```

The reader checks each list item or tuple position. It accepts an integer
where the type asks for a `Float`. For a union it tries the members in
order. A missing field that allows `none` gets that value. An optional
key can be absent. Extra fields are an error unless you pass
`allowExtra = true`, which discards them.

For a distinct type with a constructor, the reader checks the document
against the constructor's input type. It runs constructors only after
choosing a matching structure, so a discarded union member runs no
constructor. A constructor must be a top-level, unordered function with
one input that returns the requested type. This also works for a generic
constructor whose type arguments follow from that type. An unsupported
constructor or one that throws gives `Error::Mismatch` at the input path.

## Write a document

`json.write(value)` gives one line in the object's field order.
Use `indent = 2` to put items on separate lines with two spaces per
level. Use `sortKeys = true` to sort the keys of each object.
The writer accepts up to 128 nested arrays and objects. Indentation must
be nonnegative and can add up to 64 MiB of spaces to the document.

A distinct value normally contributes its payload. Implement `ToData`
from `"data"` to choose what to write, including for a value inside
another object or list. Bytes become base64 text. A duration gives its
length in seconds. An instant gives its timestamp in UTC.
A path, file, or directory gives its path as text
without accessing the file system.

```gcsl
import "json"
import Data, ToData from "data"

type Package = distinct { name: String; scratch: String }
impl ToData for Package {
    fn toData(): Data { this.name }
}

let package = Package{ name = "zlib"; scratch = "build" }
assert json.write([package]) == r"""["zlib"]"""
```

## Find an error

Import `"data"` to name the error types. `Error::Syntax` gives the
format, line, byte column, and reason. `Error::Mismatch` gives the path,
expected type, and what the reader found. `Error::NotData` identifies
a value the writer cannot represent, such as a callable or an object
with a non-string key. Paths start at `$`, so `$.packages[0].name`
means the name of the first package.
