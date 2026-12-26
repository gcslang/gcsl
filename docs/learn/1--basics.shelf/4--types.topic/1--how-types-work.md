---
title: How types work
type: concept
description: What a type is in GCSL, how exact the ones it works out are, where you write them, and what happens to an object given a smaller type.
---

A type is a set of values. `Int` is every whole number. `Bool` is just `true` and `false`. GCSL works out a type for
everything in a program before it runs, and lets you do only what works for every value in the type.

| Type | Its values |
| --- | --- |
| `Int`, `Float` | Whole numbers, and numbers with a decimal point |
| `String`, `Bool` | Text, and `true` or `false` |
| `None` | `none` and nothing else |
| `List<Int>` | Lists of whole numbers |
| `[String, Int]` | Lists of exactly two things, a string and a whole number |
| `{ name: String; days: Int }` | Objects with those fields |
| `{ [String]: Int }` | Objects with any field names, each holding a whole number |
| `Int \| String` | Anything in either |
| `Any` | Everything |

Note the signs. A type has `:` between a name and what goes there, and a value has `=`.

## Values are types too

`"disk"` is a value. It's also a type, with that one value in it. So you can say exactly which words are allowed:

```gcsl compile_fail
fn copy(to: "disk" | "server") { "copying to the {to}" }

copy("dsk")
```

```text result
error: this is a `String`, but the parameter `to` is `"disk" | "server"`
  ╭▸ example.gcsls:3:6
  │
3 │ copy("dsk")
  ╰╴     ━━━━━ this is a `String`
```

When GCSL works out a type for you, it's this exact. For `let kind = "disk"`, the type is `"disk"`, and that fits
wherever a `String` does.

## Where to write them

**In a function's parameters.** Each one needs a type, or a default to take it from.

**On an empty list or `none` that will hold more later**, if GCSL can't tell what you have in mind:

```gcsl
let mut found: List<String> = []
for name in ["photos", "music"] { found += [name.upper()] }
found
```

```gcsl result
["PHOTOS", "MUSIC"]
```

**Where you want a promise.** `let days: Int = load()` is checked on that line, whatever `load` turns into later.

## An object becomes what you say it is

An object fits a type if it has at least the fields that the type lists. Given that type, it loses the others:

```gcsl
let photos = { from = "Pictures"; keep = 30; notes = "from the old laptop" }

fn check(backup: { from: String; keep: Int }) { backup }
check(photos)
```

```gcsl result
{ from = "Pictures"; keep = 30 }
```

So what the type says is what you get. If you write the object directly in the call, GCSL reports the extra field
instead, because it's probably a spelling mistake.

In the same way, an `Int` given to a `Float` becomes one. A number and a text never turn into each other by themselves.

## Ask what something is

`is` tests a value against a type. After the question, GCSL remembers the answer:

```gcsl
fn twice(value: Int | String) {
    if value is Int { value * 2 } else { value + value }
}

[twice(4), twice("ab")]
```

```gcsl result
[8, "abab"]
```

In the first branch `value` can be multiplied, because it's known to be an `Int`. In the second it can only be a
`String`. A comparison such as `value == "disk"` narrows the type down in the same way, and so does a
[`match`](~gcsl/writing-code/choosing).

`Any` fits everything, so you can do almost nothing with it until you ask.
