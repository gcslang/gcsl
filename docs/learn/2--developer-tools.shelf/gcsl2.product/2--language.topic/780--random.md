---
title: Random Values
type: concept
description: How to sample a range, choose a list item, shuffle a list, and
  generate random hexadecimal digits.
related:
  - gcsl2/language/when-values-are-computed
---

Import `"random"` to draw values from the operating system. Each call
runs in order. Reading a binding again gives the same result.

```gcsl
import "random"

let die = random.int(1..7)
assert die >= 1 and die <= 6
let token = random.token(length = 15)
assert token.len() == 15
```

`random.int(range)` chooses uniformly among the integers in the range.
The step counts, including a negative step. An empty range throws
`Error::InvalidArgument`. `random.float()` gives a value from zero up
to but excluding one.

Use `random.choice(items)` to draw a single item. An empty list gives
`none`. `random.shuffle(items)` returns a new list with each item
present as many times as in the original list.

`random.token()` gives 32 lowercase hexadecimal digits by default.
The `length` argument counts digits. A negative length or a length above
the text expansion limit of 67,108,864 digits throws
`Error::InvalidArgument`.
