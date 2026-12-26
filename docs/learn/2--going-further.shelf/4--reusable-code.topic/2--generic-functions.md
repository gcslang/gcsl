---
title: Generic functions
type: concept
description: Write a function that works for many types and gives back exactly the one it was given.
---

A **generic** function has a type as a parameter. It goes in angle brackets after the name:

```gcsl
fn middle<T>(items: List<T>): T { items[items.len() // 2] }

[middle([1, 2, 3]), middle(["a", "b", "c"])]
```

```gcsl result
[2, "b"]
```

`T` stands for whatever the list holds. You don't have to say what it is in a call. GCSL works it out, and knows that
the first result is a number and the second is text.

## Why not use a bigger type?

Give an object to a parameter that lists only some of its fields, and the others are gone. That's often what you want,
but not in a function that passes the object on:

```gcsl
fn check(backup: { days: Int }) { assert backup.days > 0; backup }
fn checkAny<T: { days: Int }>(backup: T): T { assert backup.days > 0; backup }

let photos = { from = "Pictures"; days = 30 }
[check(photos), checkAny(photos)]
```

```gcsl result
[{ days = 30 }, { from = "Pictures"; days = 30 }]
```

The first one gives back what it said it takes. The second says "any type, as long as it has a number called `days`, and
I give you the same one back".

## Say what the type has to do

What comes after the colon is the type's **bound**. Without one, you can hold a `T` and pass it on, and that's all:

```gcsl compile_fail
fn larger<T>(a: T, b: T): T { if a > b { a } else { b } }
```

```text result
error: `>` works on numbers and strings, not `T`
  ╭▸ example.gcsls:1:34
  │
1 │ fn larger<T>(a: T, b: T): T { if a > b { a } else { b } }
  │                                  ┯   ─ this is a `T`
  │                                  │
  ╰╴                                 this is a `T`
```

A bound can be a list of fields, as above, or something that the type can do. `Comparable` is everything with an order:

```gcsl
fn larger<T: Comparable>(a: T, b: T): T { if a > b { a } else { b } }

[larger(3, 5), larger("a", "b")]
```

```gcsl result
[5, "b"]
```

Things that a type can do are called [traits](~gcsl/reusable-code/traits), and you can write your own.

## Add a field to anything

A result type can spread a type, just as a value can spread an object:

```gcsl
fn stamp<T>(backup: T): { ...T; done: Bool } { { ...backup; done = true } }

stamp({ from = "Pictures"; days = 30 })
```

```gcsl result
{ from = "Pictures"; days = 30; done = true }
```

## Name the type yourself

Now and then nothing in a call shows what the type should be. Then put it in angle brackets, as in `middle<Int>([])`.

A generic function isn't a value until its type is settled. You can't pass `middle` to something, but you can pass
`middle<Int>`.
