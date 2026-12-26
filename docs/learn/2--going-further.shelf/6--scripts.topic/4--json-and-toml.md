---
title: JSON and TOML
type: how-to
description: Read a JSON or TOML file into a type of your own, and write one from any object.
---

`parse` reads the text of a document, and a type says what you expect to be in it:

```json title="plan.json"
{
  "name": "photos",
  "days": 30,
  "targets": ["disk", "nas.local"]
}
```

```gcsl
import "json"
import File from "fs"

type Plan = { name: String; days: Int; targets: List<String> }

let plan = json.parse(File("plan.json").read(), into = Plan)

"{plan.name}: {plan.targets.len()} copies, every {plan.days} days"
```

```gcsl result
"photos: 2 copies, every 30 days"
```

TOML works in the same way, with `import "toml"` and `toml.parse`.

## When the document is wrong

The whole document is checked as you read it, so you needn't check any of it afterwards:

```json title="broken.json"
{ "name": "photos", "days": "30", "targets": [] }
```

```gcsl fails
import "json"
import File from "fs"

type Plan = { name: String; days: Int; targets: List<String> }

json.parse(File("broken.json").read(), into = Plan).name
```

```text result
error: Error::Mismatch{ path = "$.days"; expected = "Int"; found = "String" }
  ╭▸ example.gcsls:6:1
  │
6 │ json.parse(File("broken.json").read(), into = Plan).name
  ╰╴━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ `parse` threw this
```

`$` is the document, so `$.days` is its `days` field. That error is an `Error::Mismatch`, and one for text that isn't
JSON at all is an `Error::Syntax`, which has the `line` and `column`. Import `"data"` to catch either by name.

**Fields that may be missing.** Write `days?: Int` or `days: Int?`. The second gives `none` when there isn't one.

**Fields that you don't know.** These are an error too, so that a misspelt name can't go unnoticed. If you only want
part of a document, use `allowExtra = true`. The extra fields are left out of the result.

## When you don't know what's in it

Leave out `into`, and ask as you go:

```gcsl
import "json"
import File from "fs"

let document = json.parse(File("plan.json").read())

if document is Object { document.keys() } else { [] }
```

```gcsl result
["name", "days", "targets"]
```

## Write one

Any object, list, string, number, `true`, `false` or `none` can be written:

```gcsl
import "json"
import "toml"

let plan = { name = "photos"; days = 30; disk = { path = "/mnt/backup" } }

print(json.write(plan))
print(json.write(plan, indent = 2))
print(toml.write(plan))
```

```text result
{"name":"photos","days":30,"disk":{"path":"/mnt/backup"}}
{
  "name": "photos",
  "days": 30,
  "disk": {
    "path": "/mnt/backup"
  }
}
name = "photos"
days = 30

[disk]
path = "/mnt/backup"
```

`json.write` puts everything on one line unless you ask for an `indent`. `sortKeys = true` puts the fields in
alphabetical order.

- TOML can only hold an object at the top, and has nothing for `none`.
- Dates in TOML with a time and a zone become an [`Instant`](~gcsl/standard-modules/time). Others are text.
- A function can't be written. You get an `Error::NotData` that says where it is.

## Say how your own type is written

A `distinct` type is written as what's inside it. To choose something else, give it the `ToData` trait:

```gcsl
import "json"
import Data, ToData from "data"

type Days = distinct Int

impl ToData for Days {
    fn toData(): Data { "{(this: Int)} days" }
}

print(json.write({ keep = Days{ 30 } }))
```

```json result
{"keep":"30 days"}
```
