---
title: Lists and ranges
type: concept
description: Keep things in order, get at them, build new lists from old ones, and count through whole numbers.
---

A **list** holds values in order, between square brackets and with commas between them. The last one can have a comma
after it too.

```gcsl
let folders = ["Pictures", "Music", "Letters"]
folders.len()  # 3
folders[0]  # "Pictures"
folders[-1]  # "Letters"
"Music" in folders  # true
```

Positions start at 0, and negative ones count from the end.

## When an item isn't there

`folders[9]` is an error. GCSL finds it before running if it can work out both the list and the position. Otherwise the
program fails when it gets there. If an item might be missing, use a method that gives `none` instead:

```gcsl
["Pictures", "Music"].get(9)  # none
["Pictures", "Music"].first(name => name.startsWith("L"))  # none
```

`first` gives the first item, or the first one that passes a test, as here. `last` works the same way.

## Take part of one

```gcsl
[10, 20, 30, 40][1..3]  # [20, 30]
[10, 20, 30, 40][1..]  # [20, 30, 40]
[10, 20, 30, 40][..-1]  # [10, 20, 30]
```

A slice stops before its second number. It has to fit: `[10, 20][0..5]` is an error, while `[10, 20].take(5)` gives what
there is.

## Make a new one from it

A list never changes. To "add" to one, make another:

```gcsl
[1, 2] + [3]  # [1, 2, 3]
[0, ...[1, 2], 3]  # [0, 1, 2, 3]
```

The three dots put every item of another list in that place.

Most work on lists is done with a few methods that take a small function. `n => n * 2` is a function that takes `n` and
gives `n * 2`:

```gcsl
[1, 2, 3].map(n => n * 2)  # [2, 4, 6]
[1, 2, 3].filter(n => n > 1)  # [2, 3]
[1, 2, 3].isAny(n => n > 2)  # true
[3, 1, 2].sort()  # [1, 2, 3]
[1, 2, 3].sum()  # 6
```

To sort by something about each item, say what:

```gcsl
let backups = [{ name = "photos"; days = 30 }, { name = "music"; days = 7 }]
backups.sort(by = b => b.days).map(b => b.name)
```

```gcsl result
["music", "photos"]
```

[The list methods](~gcsl/built-in-methods/lists) has them all.

## Count with a range

`0..3` is a **range**: the whole numbers from 0 up to, but not including, 3. `0..=3` includes the 3.

```gcsl
(0..3).toList()  # [0, 1, 2]
(0..=3).toList()  # [0, 1, 2, 3]
(0..10).step(5).toList()  # [0, 5]
7 in 0..10  # true
```

A range stays two numbers however long it is, and has the same methods as a list. To count down, use a negative step.
Without one, a range whose end is below its start is empty:

```gcsl
(3..0).toList()  # []
(3..0).step(-1).toList()  # [3, 2, 1]
```

## Long lists cost what you use

Items are worked out when something needs them. This makes a billion squares and works out three:

```gcsl
(1..1_000_000_000).map(n => n * n).take(3)  # [1, 4, 9]
```
