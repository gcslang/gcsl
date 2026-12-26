---
title: Pass code around
type: concept
description: Write a small function where you need it, hand it to another one, and write functions that take code.
---

A function is a value. You can give it a name, put it in a list, and pass it to another function. For that you often
want one without a name, a **lambda**:

```gcsl
let double = n => n * 2

[double(4), ...[1, 2, 3].map(double), ...[1, 2, 3].map(n => n + 100)]
```

```gcsl result
[8, 2, 4, 6, 101, 102, 103]
```

What it takes is before the arrow, and what it gives is after it. With more than one, or with none, use parentheses:
`(a, b) => a + b`, `() => 42`. For several steps, put braces after the arrow.

You don't write types, because GCSL gets them from where the lambda is used. If you want to, write `(n: Int) => n * 2`.

A method works too, without its parentheses:

```gcsl
["photos", "music"].map(String.upper)  # ["PHOTOS", "MUSIC"]
```

## Take a function

A function's type has what it takes in parentheses, a colon, and what it gives:

```gcsl
fn twice(change: (Int): Int, size: Int) { change(change(size)) }

twice(n => n * 10, 7)
```

```gcsl result
700
```

Write `(Int) -> Int` to accept [ordered](~gcsl/when-code-runs/ordered-code) functions as well.

## Put the code after the call

When the last thing that a function takes is code, you can write it as a block after the parentheses. A function that
you wrote then reads like part of the language:

```gcsl
fn repeat(times: Int, body: (Int): String) {
    for i in 1..=times { body(i) }
}

repeat(3) { i => "copy {i}" }
```

```gcsl result
["copy 1", "copy 2", "copy 3"]
```

A name and an arrow at the start of the block are for what the code is given. Leave them out if it gets nothing.

## Change something outside

A lambda can change a name around it, as long as the function that you pass it to only calls it, then and there:

```gcsl
let mut total = 0
[120, 45].each(size => total += size)
total
```

```gcsl result
165
```

That's what parameters are like unless you say otherwise. If yours is going to *keep* the function, by returning it or
putting it in an object, mark it `escaping`:

```gcsl
fn later(escaping action: (): String) { { run = action } }

let job = later(() => "copied")
job.run()
```

```gcsl result
"copied"
```

A lambda given to one of those can't change the names around it, because nobody knows when it will run.

## Take code that may not be needed

What you pass to a parameter of type `Thunk<Int>` is wrapped up as code, and runs each time the function calls it. The
caller writes an ordinary value:

```gcsl
fn unless(skip: Bool, body: Thunk<Int>) { if skip { 0 } else { body() } }

[unless(false, 6 * 7), unless(true, 1 // 0)]
```

```gcsl result
[42, 0]
```

You could have written `(): Int`, and then callers would write `() => 6 * 7`. A plain `Int` would work here too, since
[values wait](~gcsl/when-code-runs/values-wait-until-needed). A `Thunk` is for when the code should be able to run more
than once, or when the function wants to catch its errors.
