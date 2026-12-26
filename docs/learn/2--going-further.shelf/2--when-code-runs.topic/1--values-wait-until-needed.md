---
title: Values wait until needed
type: concept
description: What GCSL works out and when, what counts as needing a value, and how to watch it happen.
---

GCSL works a value out the first time that something needs it, remembers the answer, and never does it again. A value
that nothing needs is never worked out.

You can watch this with `debug`, which prints a value when it's worked out and passes it on:

```gcsl
fn half(size: Int) { debug(size // 2, label = "half of {size}") }

let photos = half(120)
let _music = half(45)
[photos, photos]
```

```text result
half of 120: 60
[60, 60]
```

`photos` is used twice and worked out once. `_music` isn't worked out at all.

## Why it works this way

A file that describes a lot is usually read a little at a time. A build tool might know a thousand packages when you ask
for one. Because values wait, that costs what the one package needs, and nobody has to split the file up or load it in
pieces.

It's safe because a function without an arrow can't do anything but work out its result. Whether it runs now, later or
never, nobody can see the difference.

## What needs a value

**The result of the program.** `gcsl2 run` prints everything, so everything in the result is worked out, all the way
down.

**An `if`, a `match` or a `while`** needs the value that it decides by. Then only the branch that it picks is worked
out.

**Anything ordered**, such as `print`, needs what it's given, there and then.

**An `assert`**, as soon as anybody needs the block that it's in.

Giving something a name doesn't need it, and neither does putting it in a list or an object, passing it to a function,
or copying it with a spread.

## Objects and lists wait too

Each field and each item is a value by itself:

```gcsl
{ size = 120; share = 100 // 0 }.size  # 120
[1, 2 // 0, 3].len()  # 3
[1, 2 // 0, 3][2]  # 3
```

`map` and `filter` don't go through the whole list either. They do as much as you ask of the result, which is why this
finishes:

```gcsl
(1..1_000_000_000).filter(n => n % 7 == 0).first()  # 7
```

## Loops as well

A loop that adds something up runs when somebody wants the total. One that nobody wants never runs, even an endless one:

```gcsl
let mut n = 0
while true { n += 1 }
"done"
```

```gcsl result
"done"
```

## What this means for you

- **Give things names freely.** One that turns out not to be needed costs nothing.
- **Don't count on something running.** If it has to happen, it should be [ordered](~gcsl/when-code-runs/ordered-code)
  or an [`assert`](~gcsl/errors/check-with-assert).
- **Look at the result of a slow program first.** Printing all of a big object works out all of it. Ask for a part.
