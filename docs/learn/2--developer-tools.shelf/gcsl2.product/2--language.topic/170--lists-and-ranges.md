---
title: Lists and Ranges
type: reference
description: How GCSL 2 makes lists and ranges, what a list literal's type
  is, how it reads items and slices, joins and compares lists, and looks for
  an item with in, the list methods such as map and filter, and why a list
  computes only as much of its items and its length as is asked of it.
related:
  - gcsl2/language/iterable-methods
  - gcsl2/language/strings
  - gcsl2/language/loops
  - gcsl2/language/when-values-are-computed
---

A list holds values in order. Like every value in GCSL 2, it never changes
once made. A range is a run of integers, used to iterate and to slice. This
page lists how to make both and what you can do with them.

## Making a list

Write a list's items in brackets, separated by commas. A comma after the
last item is allowed, which suits a list written one item per line:

```gcsl
let tools = ["gcc", "make"]
let flags = [
    "-O2",
    "-Wall",
]
```

`...` copies every item of another list into the new one:

```gcsl
let base = ["-O2"]
let all = [...base, "-g", ...base]    # ["-O2", "-g", "-O2"]
```

## A list's type

`List<T>` is the type of lists whose items are all of type `T`. A list of
items of different types has their union: `List<Int | String>`.

A list literal has a more exact type, a tuple type, which gives the type of
each item in turn. The items keep their literal types:

| Expression | Type |
|---|---|
| `["debug", "release"]` | `["debug", "release"]` |
| `[1, "a"]` | `[1, "a"]` |
| `[]` | `[]` |

A tuple type fits a list type whose item type every item fits, so
`["debug", "release"]` can be given where a `List<"debug" | "release">` or
a `List<String>` is expected. Joining or spreading tuples gives a tuple.

Because a tuple's length is known before the program runs, so is whether
an index or a pattern fits it: `[1, 2][5]` is reported without running
anything. `for` over a tuple gives each item's own type:

```gcsl
for mode in ["debug", "release"] {
    match mode {
        "debug" => "-O0"
        "release" => "-O2"
    }
}    # ["-O0", "-O2"]
```

A list built up in a loop, and a list written with a type such as
`List<String>`, has a list type, and its length is checked when the
program runs. See [Types](~gcsl2/language/types).

## A list computes only as much as is asked of it

Each item is computed the first time something needs it, then never
again. An item nothing needs is never computed:

```gcsl
[1 // 0, 2][1]    # 2
```

A list's length is lazy too. A list written out, or made by `map`, knows
how many items it has without computing any of them. A list made by
`filter` finds its items as something asks for them: it tests the items
it is given in order, as far as it needs to, and no further. Asking for
more goes on from where it stopped, so each item is tested at most once,
however many times the list is read:

```gcsl
let found = (for i in 0..1000000 { i }).filter(n => n * n > 50)
found.first()    # 8, after testing the first nine numbers
```

Reading the list reaches as far as the reading needs: `found[2]` tests
until it has three items, `x in found` until it finds `x`, and a `for` loop
over it until the loop stops. `found.len()`, showing the list, and
comparing it with a list of another length reach its end.

Joining, spreading, and slicing lists share their items rather than
copying them, so an item computed through one list is computed for all of
them. Joining or spreading a list whose length isn't known yet doesn't
find it: `found + [0]` and `[...found, 0]` stay as lazy as `found`.

A slice, and `skip`, `take`, `chunk` and `windows` on a list whose length
is known, share the list's slots rather than copying them, so taking one
costs the same however long the list is.

## List methods

A list has every method of an iterable, which
[Iterable Methods](~gcsl2/language/iterable-methods) lists, with `repeat`,
`without`, and `compare` of its own.

| Method | Gives | Example | Value |
|---|---|---|---|
| `len()` | How many items there are. | `[1, 2, 3].len()` | `3` |
| `map(f)` | `f` of each item, each computed when it is needed. | `[1, 2].map(n => n * 10)` | `[10, 20]` |
| `filter(test)` | The items for which `test` gives `true`. | `[1, 2, 3, 4].filter(n => n % 2 == 0)` | `[2, 4]` |
| `first(test = none)` | The first item, or the first that passes `test`, or `none` if there is none. | `[5, 6].first()` | `5` |
| `skip(count)` | The items after the first `count`. | `[1, 2, 3].skip(1)` | `[2, 3]` |
| `take(count)` | The first `count` items, or fewer. | `[1, 2, 3].take(2)` | `[1, 2]` |
| `chunk(size)` | Lists of `size` items in turn. The last can be shorter. | `[1, 2, 3].chunk(2)` | `[[1, 2], [3]]` |
| `windows(size)` | Every run of `size` neighboring items. | `[1, 2, 3].windows(2)` | `[[1, 2], [2, 3]]` |
| `toList()` | The list itself. | `[1, 2].toList()` | `[1, 2]` |

`chunk` and `windows` throw `Error::InvalidArgument` for a size below one.
A `count` below zero counts as zero.

A list keeps an unordered callable given to `map` or `filter` and calls it
as the list's items are needed. The callable can't change its caller's
bindings. With an ordered callable, the method
[runs the calls in order](~gcsl2/language/iterable-methods#how-much-is-computed)
where you write it, even if you only read the first result.

When an unordered test in `filter` fails part of the way through the list, the
items found before the failure can still be read. Asking for anything
after it gives the failure. A `try` around a `filter` whose test can fail
finds the whole list before choosing a side: see
[Failure and Laziness](~gcsl2/language/failure-and-laziness#a-try-finds-the-length-of-a-list-it-made).

## Reading items

`xs[i]` reads the item at position `i`, counting from zero. A negative
position counts from the end, so `xs[-1]` is the last item. A position past
either end throws `Error::IndexOutOfRange`, an
[error](~gcsl2/language/errors) a `try` can catch. When the checker knows
the list's length and the position, as for a list written out, it reports
the mistake before the program runs instead.

| Expression | Value |
|---|---|
| `[10, 20, 30][0]` | `10` |
| `[10, 20, 30][-1]` | `30` |
| `[10, 20, 30][3]` | An error, found before the program runs: the list has 3 items |

The `[` of an index must be on the same line as what it indexes. A line
that starts with `[` starts a new statement, which makes a list.

## Slices

A range in the brackets slices: it gives a new list of the items in the
range. Either end of the range can be left out, to start at the beginning
or go to the end:

| Expression | Value |
|---|---|
| `[1, 2, 3, 4][1..3]` | `[2, 3]` |
| `[1, 2, 3, 4][1..=2]` | `[2, 3]` |
| `[1, 2, 3, 4][2..]` | `[3, 4]` |
| `[1, 2, 3, 4][..-1]` | `[1, 2, 3]` |
| `[1, 2, 3, 4][..]` | `[1, 2, 3, 4]` |
| `[1, 2, 3, 4][(0..4).step(2)]` | `[1, 3]` |
| `[1, 2, 3, 4][(-1..=0).step(-1)]` | `[4, 3, 2, 1]` |

A negative index counts from the end. A negative step reads backwards.
If a bound is out of range or the slice goes the wrong way for its step,
the slice throws `Error::SliceOutOfRange`. An empty slice, such as
`xs[2..2]`, is fine.

Strings slice the same way, by code point; see
[Strings](~gcsl2/language/strings).

## Joining and comparing

`+` joins two lists: `[1, 2] + [3]` is `[1, 2, 3]`.

`==` compares two lists item by item, in order. An `Int` item equals a
`Float` item of the same value, so `[1, 2] == [1, 2.0]` is `true`. Lists
of different lengths are never equal, and no item is computed to find
that out. Otherwise the first difference decides, and the items after it
are never computed:

```gcsl
[1, 1 // 0] == [2, 0]    # false
```

Two lists of different item types can be compared, because both can be
empty. Lists whose items are objects compare the objects by their fields;
see [Objects](~gcsl2/language/objects).

`<`, `<=`, `>`, and `>=` order two lists item by item, when their items can
be ordered. The first items that differ decide, and a list that runs out
first comes first:

```gcsl
[[1, 2] < [1, 3], [1] < [1, 0], ["b"] > ["a", "z"]]    # [true, true, true]
```

## Looking for an item

`x in xs` is `true` if an item of `xs` equals `x`, and `not in` is its
opposite. Items are compared in order, and the search stops at the first
one that is equal:

```gcsl
2 in [1, 2, 3]        # true
5 not in [1, 2, 3]    # true
```

Looking for a value that no item could equal is an error: `"a" in [1, 2]`
can never be `true`.

`in` also looks for a part of a string, and for a field of an object by its
name: `"name" in package`.

## Ranges

`a..b` is the range of integers from `a` up to `b`, without `b`. `a..=b`
includes `b`. A range is a value, shown as it is written:

```gcsl
let count = 3
0..count + 1    # 0..4
```

`..` binds more loosely than arithmetic, so `0..count + 1` ends at
`count + 1`. It needs no spaces around it, unlike other operators.

A range's ends are integers. A range is iterated by
[`for`](~gcsl2/language/loops) and used to slice. Ranges can't be compared
with `==`. `in` asks whether an integer is in a range, from its bounds:

```gcsl
[3 in 1..5, 5 in 1..5, 5 in 1..=5]    # [true, false, true]
```

### Choosing a step

`step(by)` gives a range with the same bounds. It sets how much to add
after each item. The default step is one. With a negative step the range
counts down. A step of zero throws `Error::InvalidArgument`.

```gcsl
let everyOther = (7..=0).step(-2)
[...everyOther]    # [7, 5, 3, 1]
```

Here `includesEnd()` is true because the range uses `..=`. The step
skips zero, so `0 in everyOther` is false. The range can answer `in`,
`len()`, `get(index)`, and `last()` from its bounds and step without
visiting each item.

### Reading the bounds

The methods read the range as written, even when iterating it gives no
items. Parenthesize a range literal to call a method on the whole range.

| Method | Result | Example | Gives |
| --- | --- | --- | --- |
| `start()` | The start of the range. | `(-3..=2).start()` | `-3` |
| `end()` | The written end, whether it is included or excluded. | `(1..5).end()` | `5` |
| `includesEnd()` | Whether the range was written with `..=`. | `(1..=5).includesEnd()` | `true` |
| `hasStart()` | Whether the range's start is written. | `(1..5).hasStart()` | `true` |
| `hasEnd()` | Whether the range's end is written. | `(1..5).hasEnd()` | `true` |

A range written in brackets can leave out an end, as in `xs[2..]`. An
[`impl` of `Index`](~gcsl2/language/traits-and-methods#the-language-s-behaviors)
can be given one, and `hasStart()` and `hasEnd()` say which ends it has:
`start()` or `end()` of an end left out stops the program.
