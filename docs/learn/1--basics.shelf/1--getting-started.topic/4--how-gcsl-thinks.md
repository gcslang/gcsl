---
title: How GCSL thinks
type: concept
description: "Five ideas that explain most of GCSL: blocks are objects, names stay put, values wait, mistakes come first, and doing is marked."
---

GCSL looks like many other languages. A few ideas underneath are its own, and most of what might surprise you comes from
one of these five.

## Every block gives a value

Braces hold a **block**, and a block always gives something. If it has fields, it gives an object of them. If it has
none, it gives its last expression:

```gcsl
size = { width = 3; height = 4 }
area = { let width = 3; let height = 4; width * height }
```

```gcsl result
{ size = { width = 3; height = 4 }; area = 12 }
```

A file is a block too, and so is the body of a function, a loop or an `if`. Learn what one of them gives, and you know
the rest.

## `=` makes, and `:=` changes

`x = 1` always makes something new. It's a field, or, with `let`, a name that only this block can use. To change a value
later, you say so when you make it, and use a different sign:

```gcsl
let mut total = 10
total := total + 5
total
```

```gcsl result
15
```

Objects and lists never change once they're made. What you change is which value a name stands for, so nobody else who
has the old value can be surprised.

## Values wait until they're needed

GCSL works something out the first time that it's used, and then remembers it. What nobody uses is never worked out.
Here, `broken` divides by zero, and it doesn't matter:

```gcsl
let sizes = { small = 1; broken = 1 // 0 }
sizes.small
```

```gcsl result
1
```

That's what makes a very large description quick to use: you pay only for the parts that you ask for. [Values wait until
needed](~gcsl/when-code-runs/values-wait-until-needed) has the details.

## Mistakes come first

Before anything runs, GCSL works out a type for every value and checks that they fit together. It's strict: a number is
never quietly turned into text, and nothing but `true` and `false` can answer a question.

```gcsl compile_fail
let sizes = { small = 1; broken = 1 + "a" }
sizes.small
```

```text result
error: `+` cannot join `Int` and `String`
  ╭▸ example.gcsls:1:35
  │
1 │ let sizes = { small = 1; broken = 1 + "a" }
  │                                   ┬━━━┬──
  │                                   │   │
  │                                   │   this is a `String`
  │                                   this is an `Int`
  │
  ╰ help: to put a value in a string, interpolate it, as in `"total: {n}"`
```

This one is reported although nobody uses `broken`. Dividing by zero had to wait for the numbers, but adding text to a
number can't ever work.

## Doing is marked

Code that only works things out can run at any time, or not at all, and nobody can tell. Printing a line is different:
it has to happen, once, in the right place. GCSL calls that **ordered** code, and a function that does any has `->`
after its parameters:

```gcsl
fn double(n: Int) { n * 2 }
fn announce(n: Int) -> { print("It's {n}") }

announce(double(21))
```

```text result
It's 42
```

Without the arrow, `announce` would be an error. So when you see a function without one, you know that calling it
changes nothing. More in [Ordered code](~gcsl/when-code-runs/ordered-code).
