---
title: Loops
type: concept
description: Go through a list, collect a result from each item, skip some, stop early, and add things up.
---

`for` goes through a list, and gives a list back with one result for each item:

```gcsl
for folder in ["Pictures", "Music"] { "/mnt/backup/{folder}" }
```

```gcsl result
["/mnt/backup/Pictures", "/mnt/backup/Music"]
```

So a loop is often all you need to turn one list into another. If the body gives nothing, as when it only prints, the
loop gives nothing either.

## What you can go through

| Written | Each time round you get |
| --- | --- |
| `for name in names` | An item of a list |
| `for i, name in names` | Its position and the item |
| `for n in 1..=5` | A whole number |
| `for letter in "abc"` | A character |
| `for name, value in object` | A field's name and its value |

If the items are lists or objects, you can take them apart on the spot:

```gcsl
for [folder, days] in [["Pictures", 30], ["Music", 7]] { "{folder}: {days} days" }
```

```gcsl result
["Pictures: 30 days", "Music: 7 days"]
```

## Leave some out

An `if` at the end of the first line lets through only the items that you want:

```gcsl
for n in 1..=10 if n % 3 == 0 { n }
```

```gcsl result
[3, 6, 9]
```

Inside the body, `continue` goes on to the next item, and `break` ends the loop. Neither adds anything to the list:

```gcsl
for n in 1..=10 {
    if n == 2 { continue }
    if n == 5 { break }
    n
}
```

```gcsl result
[1, 3, 4]
```

## Add things up

A loop can change a name from outside it, if you made it with `mut`:

```gcsl
let sizes = [120, 45, 300]
let mut total = 0
let mut largest = 0
for size in sizes {
    total += size
    if size > largest { largest := size }
}
{ total = total; largest = largest }
```

```gcsl result
{ total = 465; largest = 300 }
```

For the common cases there's a method that does it in one step. Here, `sizes.sum()` and `sizes.max()` would be enough.

## Go on until something is true

`while` repeats as long as the answer is `true`. It gives nothing itself, so it's only useful for what it changes:

```gcsl
let mut size = 1000
let mut halves = 0
while size > 10 {
    size := size // 2
    halves += 1
}
halves
```

```gcsl result
7
```

## Loops nobody needs

Like everything else, a loop waits until something needs its result, and one that nobody could need is an error:

```gcsl compile_fail
let folders = ["Pictures", "Music"]
for folder in folders { folder.upper() }
print("done")
```

```text result
error: this value is never used
  ╭▸ example.gcsls:2:1
  │
2 │ for folder in folders { folder.upper() }
  │ ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━
  │
  ╰ note: it has no effect, so it would never be computed
```

Give the result a name, or do something in the body that has an effect, such as printing.
