---
title: Functions
type: concept
description: Give a piece of code a name, say what it takes, and call it with values in order or by name.
---

`fn` gives code a name, so that you can use it again with other values:

```gcsl
fn label(folder: String, days: Int) { "{folder}, kept for {days} days" }

label("Pictures", 30)
```

```gcsl result
"Pictures, kept for 30 days"
```

The body is a block, so it gives what any block gives: an object if it has fields, and otherwise its last expression.
There's no need for a `return`.

Each parameter has a type after its name. You have to write it, because GCSL checks a function on its own, without
looking at who calls it.

## Parameters you can leave out

Give a parameter a **default** with `=`. The default also says what type it is:

```gcsl
fn backup(folder: String, days = 7, compress = false) {
    from = "/home/ada/{folder}"
    keep = days
    kind = if compress { "zip" } else { "copy" }
}

photos = backup("Pictures", days = 30)
music = backup("Music", compress = true)
```

```gcsl result wrap
{ backup = <fn backup>; photos = { from = "/home/ada/Pictures"; keep = 30; kind = "copy" }; music = { from = "/home/ada/Music"; keep = 7; kind = "zip" } }
```

**Parameters with a default are given by name.** `backup("Pictures", 30)` is an error, because a bare 30 doesn't say
what it's for. The others can be given in order or by name, and so can the first one.

`backup` shows up in the result because a function is a field of its block, like anything else without `let`. Write `let
fn` to keep it out.

## Take any number of values

Three dots before a parameter collect everything that is left into a list. The type is that of one item:

```gcsl
fn total(...sizes: Int) { sizes.sum() }

[total(), total(120, 45), total(...[1, 2, 3])]
```

```gcsl result
[0, 165, 6]
```

In a call, three dots do the opposite and spread a list out.

## Leave early

`return` ends the function there and then. It's handy for getting the odd cases out of the way first:

```gcsl
fn describe(days: Int) {
    if days == 0 { return "not kept" }
    if days == 1 { return "kept for a day" }
    "kept for {days} days"
}

[describe(0), describe(1), describe(7)]
```

```gcsl result
["not kept", "kept for a day", "kept for 7 days"]
```

## Say what it gives

GCSL works out the type of the result. You can also write it, after a colon:

```gcsl
fn half(size: Int): Int { size // 2 }

half(7)
```

```gcsl result
3
```

That's worth doing in code that others use: a mistake in the body is then reported in the body, and not wherever
somebody uses the result. A function that calls itself needs it, since its result can't be worked out from itself.

## What a function can see

A function can use names from outside, with the values they have where the function is written. It can't change them. To
give something back, give it as the result.

```gcsl
let mut price = 2
fn cost(size: Int) { size * price }
price := 5
[cost(10), price]
```

```gcsl result
[20, 5]
```

You can call a function above the place where it's written, so a file can begin with what matters and leave the details
for later. The names that the function uses still have to be made before the first call.

A function that prints, writes a file or does anything else to the world outside needs an arrow: see [Ordered
code](~gcsl/when-code-runs/ordered-code). Functions can also be passed around like other values: see [Pass code
around](~gcsl/reusable-code/pass-code-around).
