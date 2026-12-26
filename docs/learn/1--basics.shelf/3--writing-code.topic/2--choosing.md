---
title: Choosing
type: concept
description: Pick one of several values with if and match, and let GCSL check that you thought of every case.
---

## With `if`

```gcsl
let days = 30
let size = if days > 14 { "long" } else if days > 3 { "medium" } else { "short" }
size
```

```gcsl result
"long"
```

An `if` gives a value, so you can put one wherever a value goes. Only the branch that is chosen gets worked out.

The question has no parentheses around it, and its answer has to be `true` or `false`. A number or an empty string is
neither, so write `count > 0` and not just `count`.

**Without an `else`**, it gives `none` when the answer is `false`:

```gcsl
let days = 2
if days > 14 { "long" }
```

```gcsl result
none
```

`none` stands for [a value that is missing](~gcsl/types/missing-values).

## Join questions

| Written | True when |
| --- | --- |
| `a and b` | Both are true |
| `a or b` | At least one is true |
| `not a` | `a` is false |
| `x in list`, `x not in list` | The list has it, or doesn't |
| `3 <= n < 10` | `n` is in the range |

`and` and `or` stop as soon as they know the answer, so the second question can rely on the first:

```gcsl
let copies: List<Int> = []
copies.len() > 0 and copies[0] > 5
```

```gcsl result
false
```

## With `match`

When one value decides, `match` is easier to read. It takes the first line that fits:

```gcsl
let folder = "Music"
match folder {
    "Pictures" | "Videos" => 30
    "Music" => 7
    else => 1
}
```

```gcsl result
7
```

The bar means "or", and `else` fits everything. For more than one step, put braces after the arrow.

A line can also say what *type* of value fits. The code after the arrow can then use it as that type:

```gcsl
fn describe(size: Int | String) {
    match size {
        0 => "nothing"
        Int => "{size * 2} halves"
        String => size.upper()
    }
}
[describe(0), describe(4), describe("huge")]
```

```gcsl result
["nothing", "8 halves", "HUGE"]
```

## Every case counts

Leave one out, and GCSL tells you before the program runs:

```gcsl compile_fail
fn keep(kind: "photos" | "music" | "letters") {
    match kind {
        "photos" => 30
        "music" => 7
    }
}
```

```text result
error: this `match` does not handle every value
  ╭▸ example.gcsls:2:11
  │
2 │     match kind {
  │           ━━━━ this can also be `"letters"`
  │
  ╰ help: add an arm for what is missing, or an `else` arm
```

That helps most later on. Add a fourth \kind, and GCSL shows you each `match` that has to change. An `else` gives that
up, so use one only when "anything else" is really what you mean.

## Match on part of an object

Objects often have a field that says what they are. Match on that field, and the rest of the object follows:

```gcsl
let copies = [
    { kind = "disk"; path = "/mnt/backup" },
    { kind = "server"; host = "nas.local" },
]

for copy in copies {
    match copy {
        { kind: "disk" } => "to {copy.path}"
        { kind: "server" } => "to {copy.host} over the network"
    }
}
```

```gcsl result
["to /mnt/backup", "to nas.local over the network"]
```

In the first line, `copy.path` is safe to use, because everything of that \kind has one. [Enums](~gcsl/types/enums) give
such a family a name.
