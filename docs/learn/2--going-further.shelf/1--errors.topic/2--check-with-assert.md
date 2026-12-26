---
title: Check with assert
type: how-to
description: State what has to be true, and get a report of the values when it isn't.
---

`assert` checks something that ought to be true. If it isn't, it throws an error that shows the values involved:

```gcsl fails
let photos = { from = "Pictures"; keep = -1 }

assert photos.keep > 0
photos
```

```text result
error: assertion failed: photos.keep > 0
         photos.keep is -1
         photos is { from = "Pictures"; keep = -1 }
  ╭▸ example.gcsls:3:1
  │
3 │ assert photos.keep > 0
  ╰╴━━━━━━━━━━━━━━━━━━━━━━ this was thrown, and nothing caught it
```

So you seldom have to describe the problem yourself. To add a remark, put it after a comma:

```gcsl no_run
let photos = { from = "Pictures"; keep = -1 }
assert photos.keep > 0, "backups are kept for at least a day"
```

## Give callers something to catch

Put an error after the comma, and that's what is thrown:

```gcsl
fn plan(days: Int) {
    assert days > 0, Error::TooShort{ days = days }
    "every {days} days"
}

try plan(0) catch err { Error::TooShort => "never" }
```

```gcsl result
"never"
```

## Once it's checked, it's known

The rest of the block can rely on what you asserted. Here, `days` can be used as a number after the first line:

```gcsl
fn weeks(days: Int?) {
    assert days != none
    days / 7
}

weeks(21)
```

```gcsl result
3.0
```

## Checks always run

GCSL doesn't work out a value that nobody needs, but it never skips a check for that reason. Every `assert` in a block
runs before the block gives you anything, even a field that comes before the `assert`:

```gcsl fails
let photos = {
    from = "Pictures"
    keep = -1
    assert keep > 0
}
photos.from
```

```text result
error: assertion failed: keep > 0
         keep is -1
  ╭▸ example.gcsls:4:5
  │
4 │     assert keep > 0
  │     ━━━━━━━━━━━━━━━ this was thrown, and nothing caught it
  ╰╴
note: needed by this
  ╭▸ example.gcsls:6:1
  │
6 │ photos.from
  ╰╴──────
```

The same goes for a loop or an `if` that is only there to check something:

```gcsl
fn check(sizes: List<Int>) {
    for size in sizes {
        if size < 0 { throw "a size can't be {size}" }
    }
    sizes
}

try check([10, -4]) catch err { else => err.message() }
```

```gcsl result
"a size can't be -4"
```

What does wait is the block itself. If nobody needs `photos` at all, nobody needs to know whether it's right.
