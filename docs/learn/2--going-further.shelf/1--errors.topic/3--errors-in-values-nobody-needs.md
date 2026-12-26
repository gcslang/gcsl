---
title: Errors in values nobody needs
type: concept
description: Which try catches an error when values are worked out late, and why the answer is hardly ever a surprise.
---

GCSL [works a value out when it's needed](~gcsl/when-code-runs/values-wait-until-needed). An error can therefore turn up
long after the line that caused it. Three rules keep that from being confusing.

## If nobody needs it, it doesn't fail

```gcsl
let sizes = [120, 45]
let photos = { size = sizes[0]; share = 100 // 0 }
photos.size
```

```gcsl result
120
```

Dividing by zero is an error, but nobody asked for `share`. If you ask for the whole object, for example by making it
the result of the program, then you do need it, and the program fails.

## An error belongs to the line that wrote it

A `try` catches errors from the code that is written inside it. It doesn't catch one from a value that was made outside
and only happens to be needed there:

```gcsl fails
fn half(size: Int) { size // 0 }

let share = half(120)
try share catch 0
```

```text result
warning: this `try` is around code that cannot fail
  ╭▸ example.gcsls:4:1
  │
3 │ let share = half(120)
  │     ───── `share` is declared here
4 │ try share catch 0
  │ ━━━
  │
  ├ note: reading a name cannot catch a failure in the code that gave it its value
  ╰ help: put `try` around that code, or move it into a function and put `try` around the call

error: division by zero
  ╭▸ example.gcsls:1:30
  │
1 │ fn half(size: Int) { size // 0 }
  │                              ━ this is zero
  ╰╴
note: in this call
  ╭▸ example.gcsls:3:13
  │
3 │ let share = half(120)
  ╰╴            ─────────
note: needed by this
  ╭▸ example.gcsls:4:5
  │
4 │ try share catch 0
  ╰╴    ─────
```

The mistake is in the line with `half`, which is not in the `try`. GCSL warns you about a `try` like this one, since
nothing in it can fail. Put the call where the `try` is:

```gcsl
fn half(size: Int) { size // 0 }

try half(120) catch 0
```

```gcsl result
0
```

## A `try` gives you all of one side

If any part of the result can fail, the `try` finds out before it answers. You never get half of the first value and an
error later:

```gcsl
fn part(size: Int) { 100 // size }

let nothing = { name = "none"; share = 0 }
let plan = try { { name = "photos"; share = part(0) } } catch nothing
plan.name
```

```gcsl result
"none"
```

`name` itself was fine, but the object it was in wasn't.

This has a price for long lists. A `try` around `sizes.filter(check)` has to run `check` on every item, if `check` can
throw, because each one might fail. When you need only the first match, say so inside the `try`:

```gcsl
fn check(size: Int) {
    if size < 0 { throw "a size can't be {size}" }
    size > 50
}

try [10, 60, -1].filter(check).first() catch none
```

```gcsl result
60
```

The search ended at 60 and never got as far as the -1.

## The same error each time

A value that failed isn't tried again. Whoever needs it next gets the same error, from the same line.
