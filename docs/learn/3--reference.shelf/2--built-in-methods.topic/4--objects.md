---
title: Objects
type: reference
description: Every method that objects have.
---

A method that takes a function calls it with the key and the value.

## Look inside

```gcsl
{ from = "Pictures"; keep = 30 }.len()  # 2
{}.isEmpty()  # true
{ from = "Pictures"; keep = 30 }.keys()  # ["from", "keep"]
{ from = "Pictures"; keep = 30 }.values()  # ["Pictures", 30]
{ from = "Pictures"; keep = 30 }.entries()  # [["from", "Pictures"], ["keep", 30]]
{ from = "Pictures"; keep = 30 }.has("keep")  # true
{ from = "Pictures"; keep = 30 }.get("keep")  # 30
```

Everything comes in the order that the fields were written. `"keep" in object` is another way to write `has`.

`get` gives `none` if there's no such field. `object["keep"]` reads a field by its key too, but throws an
`Error::KeyNotFound`.

## Keep some fields

```gcsl
{ photos = 40; music = 7 }.filter((_name, size) => size > 10)  # { photos = 40 }
{ photos = 40; music = 7; tv = 90 }.pick("music", "tv")  # { music = 7; tv = 90 }
{ photos = 40; music = 7; tv = 90 }.omit("tv")  # { photos = 40; music = 7 }
```

`pick` skips a key that isn't there.

## Change them

Each gives a new object. These two take a function of one thing, the value or the key:

```gcsl
{ photos = 40; music = 7 }.mapValues(size => size * 2)  # { photos = 80; music = 14 }
{ photos = 40; music = 7 }.mapKeys(name => name.upper())  # { PHOTOS = 40; MUSIC = 7 }
```

## Put two together

```gcsl
{ from = "Pictures"; keep = 30 }.merge({ keep = 7 })  # { from = "Pictures"; keep = 7 }
```

`{ ...a; ...b }` does the same. `mergeDeep` also merges the objects inside:

```gcsl
let usual = { from = "Pictures"; disk = { path = "/mnt/backup"; keep = 30 } }

usual.mergeDeep({ disk = { keep = 7 } })
```

```gcsl result
{ from = "Pictures"; disk = { path = "/mnt/backup"; keep = 7 } }
```

## Go through them

`each` runs a function for every field and gives nothing back:

```gcsl
{ photos = 40; music = 7 }.each((name, size) => print("{name}: {size} GB"))
```

```text result
photos: 40 GB
music: 7 GB
```

To get a list, use a loop: `for name, size in sizes { "{name}: {size} GB" }`.

## When a field has a method's name

A field wins over a method. To reach the method, go through `Object`:

```gcsl
let shelf = { keys = 3; coins = 12 }

[shelf.keys, Object.keys(shelf)]
```

```gcsl result
[3, ["keys", "coins"]]
```

`shelf.keys()` is an error, and its message says to write this.
