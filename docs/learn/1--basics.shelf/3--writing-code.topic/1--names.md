---
title: Names
type: concept
description: Give a value a name, keep it private or make it a field, and change what it stands for.
---

You give a value a name with `=`. What you write in front decides who can see it, and whether it can change.

| Written | Makes | Can change |
| --- | --- | --- |
| `days = 7` | A field | No |
| `let days = 7` | A private name | No |
| `mut days = 7` | A field | Yes |
| `let mut days = 7` | A private name | Yes |

A field is part of the object that the block gives. A private name is only for the code in its block.

```gcsl
let hours = 36
days = hours / 24
```

```gcsl result
{ days = 1.5 }
```

A `#` starts a comment, which goes on to the end of the line.

## Change one

Say `mut` when you make it, and then use `:=`:

```gcsl
let mut size = 10
size := size * 2
size += 5
size
```

```gcsl result
25
```

`+=` is short for adding and changing in one step. `-=`, `*=`, `/=`, `//=`, `%=` and `**=` work the same way.

A plain `=` always makes a new name, so a slip of the finger can't change something by accident. Forget the `mut`, and
GCSL tells you where to put it.

**Changing a name doesn't change values that you already took from it:**

```gcsl
let mut size = 10
let before = size
size := 99
[before, size]
```

```gcsl result
[10, 99]
```

Most code needs no `mut` at all. It's mainly useful for [adding things up in a loop](~gcsl/writing-code/loops).

## Where a name works

A name works from the line after it's made to the end of its block, and in every block inside that one. You can make a
second private name that is spelled the same. It hides the first from there on:

```gcsl
let size = 10
let size = size + 1
size
```

```gcsl result
11
```

Two fields of one block can't share a name.

## What a name can look like

A name starts with a letter or `_`. After that it can also have digits, `-` and `+`, so `zlib-ng` and `c++` are names.
That's why operators need spaces.

Put any other name in backticks. This also works for GCSL's own words:

```gcsl
`rust 1.96` = "installed"
`if` = "a field called if"
```

```gcsl result
{ `rust 1.96` = "installed"; `if` = "a field called if" }
```

## Say what type it is

You seldom need to, but you can write a type after the name. GCSL then holds you to it:

```gcsl
let mut days: Int = 7
days += 7
days
```

```gcsl result
14
```

Setting `days` to `"two weeks"` would now be an error on that line. Without the type, it would be allowed, and you would
hear about it only where the text is used as a number. See [How types work](~gcsl/types/how-types-work).

## Names that nobody uses

GCSL warns about a private name that is never used, since it's often a spelling mistake or something left over. If you
mean it, start the name with an underscore:

```gcsl
let _spare = 3
let used = 4
used
```

```gcsl result
4
```
