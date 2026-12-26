---
title: Objects
type: concept
description: Group named values, copy an object with changes, use names that you only know later, and go through the fields.
---

An **object** is a set of named fields. You make one with a block that has fields in it, and read a field with a dot.

```gcsl
let photos = {
    from = "Pictures"
    keep = 30
    label = "{from}, kept for {keep} days"
}
photos.label
```

```gcsl result
"Pictures, kept for 30 days"
```

Fields go on lines of their own, or have semicolons between them. A field can use the ones above it by name. A name that
only the block itself needs starts with `let`, and isn't a field:

```gcsl
{ let hours = 3; minutes = hours * 60 }
```

```gcsl result
{ minutes = 180 }
```

## Copy one with changes

An object never changes. To get a different one, spread the first into a new block with three dots, then give the fields
that differ:

```gcsl
let standard = { keep = 7; compress = true }

photos = { ...standard; keep = 30 }
music = { ...standard; folder = "Music" }
```

```gcsl result wrap
{ photos = { keep = 30; compress = true }; music = { keep = 7; compress = true; folder = "Music" } }
```

**The last one wins**, so the order matters: what you write after the spread replaces what came from it.

**The replacement has to be the same type.** `keep` is a number, so it can't become text. Whatever reads `keep` can rely
on that.

**A spread doesn't make names.** Inside the new block, write `standard.keep` if you need it, and not just `keep`.

Only the top level is copied field by field. To change something further in, spread at each level, or use `mergeDeep`:

```gcsl
let job = { name = "photos"; copy = { keep = 7; compress = true } }
job.mergeDeep({ copy = { keep = 30 } })
```

```gcsl result
{ name = "photos"; copy = { keep = 30; compress = true } }
```

> [!WARNING] A dotted name replaces the whole inner object
> `{ ...job; copy.keep = 30 }` looks as if it changes one field. It makes a new `copy` with nothing in it but `keep`.

## Add a field only sometimes

Spread an `if`. When the answer is `false`, it adds nothing:

```gcsl
let quiet = false
{ name = "photos"; ...if not quiet { { report = "daily" } } }
```

```gcsl result
{ name = "photos"; report = "daily" }
```

There are two pairs of braces because the outer ones belong to the `if` and the inner ones make the object.

## Use a name from a value

`$name` makes a field whose name is whatever `name` holds. Together with a loop, that turns a list into an object:

```gcsl
{ ...for name in ["photos", "music"] { { $name = "/mnt/backup/{name}" } } }
```

```gcsl result
{ photos = "/mnt/backup/photos"; music = "/mnt/backup/music" }
```

Square brackets do the same for any expression, and the name doesn't have to be text. Read such a field the same way:

```gcsl
let ports = { [80] = "http"; [443] = "https" }
ports[443]  # "https"
```

A name with a space or another odd character goes in backticks: `` `two words` = 1 ``.

## Look at the fields

```gcsl
let keep = { photos = 30; music = 7 }
"photos" in keep  # true
keep.keys()  # ["photos", "music"]
keep.mapValues(days => days * 24)  # { photos = 720; music = 168 }
for name, days in keep { "{name}: {days}" }  # ["photos: 30", "music: 7"]
```

The order is the one that you wrote them in. It makes no difference to `==`, which compares names and values.

[The object methods](~gcsl/built-in-methods/objects) has the rest.

## Take one apart

```gcsl
let photos = { from = "Pictures"; keep = 30 }
let { from; keep } = photos
"{from}, {keep}"
```

```gcsl result
"Pictures, 30"
```

This makes a name for each field that you list. Lists work too: `let [first, ...others] = folders`.
