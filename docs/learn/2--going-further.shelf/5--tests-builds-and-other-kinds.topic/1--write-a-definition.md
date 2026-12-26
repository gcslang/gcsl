---
title: Write a definition
type: how-to
description: Write a test, a build or whatever else your tool has a word for, and call it by name.
---

A build tool wants to know which of your functions are builds, and a test runner which are tests. So GCSL lets a tool
add words of its own that you use in place of `fn`. Each word is a **kind**, and what you write with it is a
**definition**:

```gcsl title="checks.gcsl" fold
defkind test<R>(name: String, body: () -> R) -> String {
    try { body(); "{name}: ok" } catch err { else => "{name}: {err.message()}" }
}
```

```gcsl
import test from "./checks.gcsl"

fn weeks(days: Int) { days / 7 }

test whole_week() { assert weeks(7) == 1 }
test one_day() { assert weeks(1) == 0 }

[test@whole_week(), test@one_day()]
```

```gcsl result wrap
["whole_week: ok", "one_day: assertion failed: weeks(1) == 0\n  weeks(1) is 0.14285714285714285"]
```

Here `test` comes from `checks.gcsl`, which you can open to see how it's made. GCSL has no kinds of its own except `fn`:
they come from the tool you're using, or from [a file of yours](~gcsl/tests-builds-and-other-kinds/declare-a-kind).

## A definition is a function

It can take parameters, say what it gives back, and be passed around. Its name has the kind in front, joined by `@`:

```gcsl
import test from "./checks.gcsl"

test keeps(days: Int) { assert days > 0 }

[30, 0].map(test@keeps)
```

```gcsl result
["keeps: ok", "keeps: assertion failed: days > 0\n  days is 0"]
```

So a `test` and a `fn` can share a name without getting mixed up. A name may also have dots in it, as in `package
org.example.photos() { … }`.

**Calling a definition calls its kind**, which decides what to do with the body. This `test` runs it and catches what it
throws. Another might run it twice, or only write down that it exists.

**Tools usually find definitions for you.** A test runner looks through your files for every `test`, so you write them
and never call them. The `gcsl2` command doesn't do this itself: it runs a file, and leaves tests and builds to other
programs.

## Ordered or not

Some kinds, such as this `test`, let the body [do things in order](~gcsl/when-code-runs/ordered-code): print, write
files, run commands. You don't have to write `->` for that.

Others only want a value, so that they can work it out when it's needed, or not at all. There, a body that does
something is an error, and so is `->`. The kind's author chooses, and GCSL tells you if you get it wrong.

## Where definitions live

A file or a block can hold definitions beside its fields, but they aren't fields. They don't show up in the object:

```gcsl
import test from "./checks.gcsl"

let photos = {
    keep = 30
    test keeps_some() { assert keep > 0 }
}

[photos.test@keeps_some(), photos.keys()]
```

```gcsl result
["keeps_some: ok", ["keep"]]
```

`{ ...photos; keep = 0 }` would copy the test too, and it would then check the new `keep`.

To use one from another file, import it by its full name: `import test@whole_week from "./weeks.gcsl"`. Put `let` in
front of a definition to keep it to its own block.
