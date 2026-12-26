---
title: Lists
type: reference
description: Every method for a list, a range, a string's characters, or anything else that you can loop over.
---

These work on everything that a `for` can go through. Those that give a sequence always give a list, and [work it out as
it's needed](~gcsl/when-code-runs/values-wait-until-needed).

## Ask about a list

```gcsl
[4, 8, 15].len()  # 3
[].isEmpty()  # true
[4, 8, 15].contains(8)  # true
[4, 8, 15].isAny(n => n > 10)  # true
[4, 8, 15].isAll(n => n > 10)  # false
[4, 8, 15].count(n => n.isEven())  # 2
```

`8 in [4, 8, 15]` is another way to write `contains`.

## Find an item

Each gives `none` if there's nothing to find:

```gcsl
[4, 8, 15].first()  # 4
[4, 8, 15].first(n => n > 5)  # 8
[4, 8, 15].last()  # 15
[4, 8, 15].last(n => n < 10)  # 8
[4, 8, 15].get(1)  # 8
[4, 8, 15].get(-1)  # 15
[4, 8, 15].get(9)  # none
[4, 8, 15].indexOf(15)  # 2
[4, 8, 15].findIndex(n => n > 5)  # 1
```

`list[1]` reads an item too, but throws an `Error::IndexOutOfRange` if it isn't there.

## Keep some items

```gcsl
[4, 8, 15].filter(n => n.isEven())  # [4, 8]
[4, 8, 15].take(2)  # [4, 8]
[4, 8, 15].skip(2)  # [15]
[4, 8, 15].takeWhile(n => n < 10)  # [4, 8]
[4, 8, 15].skipWhile(n => n < 10)  # [15]
[4, 8, 15][1..]  # [8, 15]
[4, 8, 4].without(4)  # [8]
[4, 8, 4].unique()  # [4, 8]
["a.jpg", "b.jpg", "c.txt"].unique(by = name => name[-3..])  # ["a.jpg", "c.txt"]
```

`take` and `skip` don't mind a list that is too short. A slice does.

## Turn items into something else

```gcsl
[1, 2, 3].map(n => n * 10)  # [10, 20, 30]
[1, 2, 3].flatMap(n => [n, n])  # [1, 1, 2, 2, 3, 3]
[[1, 2], [3]].flatten()  # [1, 2, 3]
["a", "b"].enumerate()  # [[0, "a"], [1, "b"]]
["a", "b"].zip([1, 2])  # [["a", 1], ["b", 2]]
```

`flatten` takes away one level. `zip` stops when either side runs out.

## Combine them into one value

```gcsl
[4, 8, 15].sum()  # 27
[4, 8, 15].product()  # 480
["a", "b"].join(", ")  # "a, b"
[4, 8, 15].fold(100, (total, n) => total - n)  # 73
[4, 8, 15].reduce((a, b) => a * 10 + b)  # 495
```

`fold` starts from a value of yours. `reduce` starts from the first item, and gives `none` for an empty list.

## Put them in order

```gcsl
[8, 15, 4].sort()  # [4, 8, 15]
[8, 15, 4].sort(descending = true)  # [15, 8, 4]
["music", "tv"].sort(by = name => name.len())  # ["tv", "music"]
[8, 15, 4].min()  # 4
["music", "tv"].max(by = name => name.len())  # "music"
[8, 15, 4].reverse()  # [4, 15, 8]
```

Items that come out equal stay in the order that they had. `min` and `max` give `none` for an empty list.

## Put lists together or cut them up

```gcsl
[1, 2] + [3]  # [1, 2, 3]
[1, 2].concat(3..5)  # [1, 2, 3, 4]
[1, 2].repeat(2)  # [1, 2, 1, 2]
[1, 2, 3, 4, 5].chunk(2)  # [[1, 2], [3, 4], [5]]
[1, 2, 3, 4].windows(2)  # [[1, 2], [2, 3], [3, 4]]
[4, 8, 15].partition(n => n.isEven())  # [[4, 8], [15]]
```

`partition` gives the items that pass, then those that don't. `concat` takes anything that you can loop over, and `+`
only a list.

## Make an object

```gcsl
["ant", "bee", "asp"].group(name => name[0])  # { a = ["ant", "asp"]; b = ["bee"] }
["ant", "bee"].keyed(name => name[0])  # { a = "ant"; b = "bee" }
[["a", 1], ["b", 2]].toObject()  # { a = 1; b = 2 }
```

With `keyed` and `toObject`, two items with the same key are an error.

## Everything else

`toList()` makes a list out of anything else that you can loop over. `each(body)` runs a function for every item and
gives nothing back.

`contains`, `flatten`, `sum`, `join`, `min` and `sort` need items that suit them. For most mistakes, GCSL tells you
before the program runs.

Only a list has `without`, `repeat` and `+`. For anything else, call `toList()` first.
