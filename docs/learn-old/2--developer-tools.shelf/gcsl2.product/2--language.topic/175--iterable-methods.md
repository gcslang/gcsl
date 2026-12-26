---
title: Iterable Methods
type: reference
description: The methods every list, range, string and iterable of your own has, for making new sequences, asking about items, combining them and putting them in order.
related:
  - gcsl2/language/lists-and-ranges
  - gcsl2/language/traits-and-methods
  - gcsl2/language/when-values-are-computed
---

Every value whose type implements `Iterable` has these methods: lists,
ranges, strings, and any type of your own with an `impl` of `Iterable`. A
string is an iterable of its code points, each a string of one code point.

A method that gives a sequence gives a list, whatever it is called on. A
list is an iterator, and computes only as much as is asked of it, so a list
made from an endless iterator never ends, and gives as many items as are
read from it:

```gcsl
type Naturals = distinct Int
impl Iterator<Int> for Naturals {
    fn next(): [Int, Iterator<Int>]? { [(this: Int), Naturals{ (this: Int) + 1 }] }
}
Naturals{ 0 }.map(n => n * n).take(4)    # [0, 1, 4, 9]
```

## Making a new sequence

| Method | Gives | Example | Value |
| --- | --- | --- | --- |
| `map(f)` | `f` of each item. | `[1, 2].map(n => n * 10)` | `[10, 20]` |
| `filter(test)` | The items that pass `test`. | `[1, 2, 3, 4].filter(n => n % 2 == 0)` | `[2, 4]` |
| `flatMap(f)` | The items of `f` of each item: `map`, then `flatten`. | `[1, 2].flatMap(n => [n, n])` | `[1, 1, 2, 2]` |
| `flatten()` | The items of each item, which must be iterables. One level. | `[[1], [2, [3]]].flatten()` | `[1, 2, [3]]` |
| `take(count)` | The first `count` items, or fewer. | `[1, 2, 3].take(2)` | `[1, 2]` |
| `skip(count)` | The items after the first `count`. | `[1, 2, 3].skip(1)` | `[2, 3]` |
| `takeWhile(test)` | The items until the first that fails `test`. | `[1, 2, 5, 1].takeWhile(n => n < 3)` | `[1, 2]` |
| `skipWhile(test)` | The items from the first that fails `test`. | `[1, 2, 5, 1].skipWhile(n => n < 3)` | `[5, 1]` |
| `zip(other)` | Each item paired with `other`'s at its position. Stops when either ends. | `[1, 2, 3].zip("ab")` | `[[1, "a"], [2, "b"]]` |
| `enumerate()` | Each item with its position. | `["a", "b"].enumerate()` | `[[0, "a"], [1, "b"]]` |
| `chunk(size)` | Lists of `size` items in turn. The last can be shorter. | `[1, 2, 3].chunk(2)` | `[[1, 2], [3]]` |
| `windows(size)` | Every run of `size` neighboring items. | `[1, 2, 3].windows(2)` | `[[1, 2], [2, 3]]` |
| `unique(by = item)` | The first of each group of items whose keys are equal. | `[3, 1, 3, 2, 1].unique()` | `[3, 1, 2]` |
| `concat(other)` | The items, then `other`'s. | `[1, 2].concat(3..5)` | `[1, 2, 3, 4]` |

`chunk` and `windows` throw `Error::InvalidArgument` for a size below one.
A `count` below zero counts as zero. `unique` compares keys with `==`, so a
type's own [`Equatable`](~gcsl2/language/traits-and-methods#the-language-s-behaviors)
decides which are equal. `by` is a key function, and can be given first by
position: `names.unique(n => n.lower())`. `unique` finds each key among
those it has kept as an object finds a key, so its time grows only a
little faster than the list's length. A key that holds a range, a callable or
a type cannot be an object's key, so such keys are compared with each
other one by one.

## Asking about the items

| Method | Gives | Example | Value |
| --- | --- | --- | --- |
| `len()` | How many items there are. | `"aé🙂".len()` | `3` |
| `isEmpty()` | Whether there are no items. | `(3..3).isEmpty()` | `true` |
| `contains(item)` | Whether an item is equal to `item`. `in` calls it. | `[1, 2].contains(2)` | `true` |
| `isAny(test)` | Whether any item passes `test`. | `[1, 5].isAny(n => n > 3)` | `true` |
| `isAll(test)` | Whether every item passes `test`. | `[1, 5].isAll(n => n > 3)` | `false` |
| `count(test)` | How many items pass `test`. | `[1, 5, 7].count(n => n > 3)` | `2` |
| `first(test = none)` | The first item, or the first that passes `test`. | `[1, 5, 7].first(n => n > 3)` | `5` |
| `last(test = none)` | The last item, or the last that passes `test`. | `[1, 5, 7].last(n => n < 6)` | `5` |
| `get(index)` | The item at `index`. A negative index counts from the end. | `[1, 5, 7].get(-1)` | `7` |
| `findIndex(test)` | The position of the first item that passes `test`. | `[1, 5, 7].findIndex(n => n > 3)` | `1` |
| `indexOf(item)` | The position of the first item equal to `item`. | `["a", "b"].indexOf("b")` | `1` |
| `min(by = item)` | The least item, or the one whose key is least. | `["bb", "a"].min(s => s.len())` | `"a"` |
| `max(by = item)` | The greatest item, or the one whose key is greatest. | `[3, 9, 4].max()` | `9` |

`first`, `last`, `get`, `findIndex`, `indexOf`, `min`, and `max` give `none`
when there is no such item. `min` and `max` give the first of several equal
items, and need items, or keys, that are
[`Comparable`](~gcsl2/language/traits-and-methods#the-language-s-behaviors).
Without `by`, the items themselves must be comparable.

`isAny`, `isAll`, `first`, `findIndex` and `indexOf` stop at the item that
decides, so they can be asked of an endless iterator. `len()` and `last()`
never return for one.

## Combining the items

| Method | Gives | Example | Value |
| --- | --- | --- | --- |
| `reduce(f)` | `f` of the first two items, then of that and the third, and so on. | `[1, 2, 3, 4].reduce((a, b) => a * b)` | `24` |
| `fold(start, f)` | The same, starting from `start`. | `["a", "b"].fold(0, (n, s) => n + s.len())` | `2` |
| `sum()` | The items added. `0`, or `0.0`, when empty. | `[1, 2.5].sum()` | `3.5` |
| `product()` | The items multiplied. `1`, or `1.0`, when empty. | `(1..=4).product()` | `24` |
| `join(separator = "")` | The items' text, with `separator` between each two. | `[1, 2, 3].join(", ")` | `"1, 2, 3"` |

`reduce` gives `none` when there are no items.

`sum` and `product` take numbers only. They give an `Int` for items of
type `Int`, a `Float` for items of type `Float`, which is `0.0` or `1.0`
when there are none, and `Int | Float` for a mix. `join` takes items that
implement `ToString`.

A list written out has the types of exactly the items written, as in
`[1, 2]`, whose items are `1 | 2`. A method that takes an item, or a
callable that gives one, takes any value of the items' wider type, so
`[1, 2].without(3)` is `[1, 2]`, and `[3, 1, 2].reduce((a, b) => a * b)`
is `6`. A method that gives items out keeps their types.

## Collecting the items

| Method | Gives | Example | Value |
| --- | --- | --- | --- |
| `toList()` | A list of the items. | `(1..4).toList()` | `[1, 2, 3]` |
| `sort(by = item, descending = false)` | A list of the items in order. | `["bb", "a", "cc"].sort(s => s.len())` | `["a", "bb", "cc"]` |
| `reverse()` | A list of the items in reverse order. | `(1..4).reverse()` | `[3, 2, 1]` |
| `partition(test)` | A list of the items that pass `test`, and one of those that fail. | `[1, 5, 2].partition(n => n > 1)` | `[[5, 2], [1]]` |

`sort` is stable in both directions: items whose keys are equal keep the
order they came in, with `descending = true` too. Its keys, like `min`'s,
must be `Comparable`. A string's own `reverse()` gives a string:
`"abc".reverse()` is `"cba"`.

Keys of different types, such as `[1, "a"].sort()`, throw
`Error::WrongThis` when they are compared.

## Doing something with each item

`each(body)` runs `body` for each item, in order. Use it when you need
the effects of the call and have no use for a result.

```gcsl
["zlib", "curl"].each(name => print(name))
```

You can also give an ordered test to `count`, `isAny`, `isAll`, and
`findIndex`. The method runs where you write it, even if you never use
its result. It still stops as soon as it has the answer. For example,
`isAny` stops after the first item that passes, while `count` tests
every item.

## Lists only

| Method | Gives | Example | Value |
| --- | --- | --- | --- |
| `repeat(count)` | The items `count` times over. | `[1, 2].repeat(2)` | `[1, 2, 1, 2]` |
| `without(item)` | Every item not equal to `item`. | `[1, 2, 1].without(1)` | `[2]` |
| `compare(other)` | `-1`, `0`, or `1`: the first items that differ decide. | `[1, 2].compare([1, 3])` | `-1` |

`repeat` throws `Error::InvalidArgument` for a count below zero.

## Ranges

A range works out `len()`, `contains()`, `last()` and `get()` from its
bounds, without going through its integers:

```gcsl
[(0..1000000).len(), (0..1000000).last(), (0..10).get(-2)]    # [1000000, 999999, 8]
```

## How much is computed

When you call a built-in collection method directly, an ordered callback
makes the method run where you write it. For example, this `map` prints all
three numbers in order, even though only the first result is read.

```gcsl
let doubled = [1, 2, 3].map(n => { print(n); n * 2 })
doubled.first()    # 2
```

The method calls the callback once per item it visits, in order. `first`
can stop at the first match. `takeWhile` and `skipWhile` stop testing at
the first item that fails the test. With an ordered test, `last` visits
every item in order, even for a range. `sort` computes the keys in input
order before sorting.

An ordered lambda runs before the method returns, so its changes to your
bindings are available immediately. Here the test sees `3` and stops.

```gcsl
let mut seen = []
let small = [1, 2, 3, 4].takeWhile(n => {
    print(n)
    seen += [n]
    n < 3
})
[seen, small]    # [[1, 2, 3], [1, 2]]
```

Changing a binding alone doesn't make a lambda ordered. Without the
`print`, this `takeWhile` could keep the lambda to run later. The checker
then rejects the change to `seen`.

When you pass an unordered callback on to `map`, `filter`, or an object's
`mapValues`, mark your
[parameter `escaping`](~gcsl2/language/functions#callable-parameters).
The method can keep it after your function returns. The same rule applies
if you first store the method in a binding.

```gcsl
fn transform(xs: List<Int>, escaping f: (Int): Int): List<Int> {
    xs.map(f)
}
transform([1, 2, 3], n => n * 2)    # [2, 4, 6]
```

An ordered `map` or `filter` over an endless iterator never finishes. If
you need only a prefix, use `take` before the ordered operation. If you
store a method as a function, its declared parameter types apply.

With unordered callbacks the methods compute only as much as is asked of
them, as a list does.

- A method that gives a sequence makes it at once, and finds its items,
  and its length, as they are needed:

  ```gcsl
  let big = (for i in 0..1000000 { i }).takeWhile(n => n * n < 50)
  big.len()    # 8, after testing the first nine numbers
  ```

- Each item is tested at most once, however many times the result is read,
  and the methods that ask a question stop at the item that answers it.
- A lazy sequence keeps the callable it was given and calls it as its items
  are needed. That callable can't change its caller's bindings. A method
  that gives one value, such as `isAny` or `fold`, runs its callable
  where it is called, so a lambda given to it can change bindings:

  ```gcsl
  let mut seen = 0
  let found = [1, 2, 3, 4].isAny(n => { seen += 1; n > 1 })
  [found, seen]    # [true, 2]
  ```

- A failure in a callable fails the item, or the part of the sequence, that
  needed it, and is thrown where it is read. A `try` around a sequence whose
  callable can fail finds the whole sequence before choosing a side: see
  [Failure and Laziness](~gcsl2/language/failure-and-laziness#a-try-finds-the-length-of-a-list-it-made).

A call through a trait throws what the `impl`s it can reach throw, so
`(1..3).isAny(n => n > 1)` can't throw, and neither can a method of your own
iterable, unless its `iterate()`, or its iterator's `next()`, can.
