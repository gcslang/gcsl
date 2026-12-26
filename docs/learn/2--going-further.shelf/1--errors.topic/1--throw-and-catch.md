---
title: Throw and catch
type: concept
description: Say that something went wrong, recover from it where you can, and see which errors a piece of code can cause.
---

When code can't give a sensible answer, it **throws** an error. The error goes back through the calls that led there
until something **catches** it. If nothing does, the program ends and shows what happened.

```gcsl
fn keep(days: Int) {
    if days < 1 { throw "can't keep a backup for {days} days" }
    "kept for {days} days"
}

[try keep(7) catch "not kept", try keep(0) catch "not kept"]
```

```gcsl result
["kept for 7 days", "not kept"]
```

`try … catch` gives the value of what comes after `try`, or, if that fails, of what comes after `catch`.

## When nothing catches it

```gcsl fails
fn keep(days: Int) {
    if days < 1 { throw "can't keep a backup for {days} days" }
    "kept for {days} days"
}

keep(0)
```

```text result
error: can't keep a backup for 0 days
  ╭▸ example.gcsls:2:19
  │
2 │     if days < 1 { throw "can't keep a backup for {days} days" }
  │                   ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ this was thrown, and nothing caught it
  ╰╴
note: in this call
  ╭▸ example.gcsls:6:1
  │
6 │ keep(0)
  ╰╴───────
```

First comes the line that failed, and then what needed it, one step at a time.

## Catch one kind and not another

Give the error a name after `catch`, and then a line for each \kind, as in a `match`:

```gcsl
fn share(sizes: List<Int>, place: Int, people: Int) {
    try sizes[place] // people catch err {
        Error::DivisionByZero => 0
        Error::IndexOutOfRange => -err.index
    }
}

[share([90, 60], 0, 3), share([90, 60], 0, 0), share([90, 60], 5, 3)]
```

```gcsl result
[30, 0, -5]
```

GCSL knows which errors the code after `try` can throw. Leave one out, and it tells you, so nothing slips through. Use
`else => throw err` to pass on the ones that you don't want to deal with here.

Asking for an item that isn't there and dividing by zero are errors like your own. [Built-in
errors](~gcsl/the-language/built-in-errors) lists them all.

## Throw your own kinds

`throw "…"` is enough when the text is only for people. If callers should be able to tell errors apart, throw one with a
name and some fields:

```gcsl
fn open(folder: String, days: Int) {
    if folder == "" { throw Error::NoFolder{ after = days } }
    if days < 1 { throw Error::TooShort{ days = days } }
    folder
}

try open("", 7) catch err {
    Error::NoFolder => "Pictures"
    Error::TooShort => throw err
}
```

```gcsl result
"Pictures"
```

You don't have to declare it first. Do so if you want to give it a message of its own, which is what people see when
nobody catches it:

```gcsl fails
type Error::NoFolder = { path: String }

impl Error for Error::NoFolder {
    fn message(): String { "there is no folder {this.path}" }
}

throw Error::NoFolder{ path = "/mnt/backup" }
```

```text result
error: there is no folder /mnt/backup
  ╭▸ example.gcsls:7:1
  │
7 │ throw Error::NoFolder{ path = "/mnt/backup" }
  ╰╴━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ this was thrown, and nothing caught it
```

## Say why

An error deep inside a program seldom makes sense by itself. Catch it, and throw a better one `from` it. Both are shown:

```gcsl fails
fn read(path: String): Int { throw "{path} is empty" }

fn settings() {
    try read("backups.conf") catch err {
        else => throw "couldn't load the settings" from err
    }
}

settings()
```

```text result
error: couldn't load the settings
  ╭▸ example.gcsls:5:17
  │
5 │         else => throw "couldn't load the settings" from err
  │                 ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ this was thrown, and nothing caught it
  ╰╴
note: in this call
  ╭▸ example.gcsls:9:1
  │
9 │ settings()
  ╰╴──────────
note: it was thrown from this error: backups.conf is empty
  ╭▸ example.gcsls:1:30
  │
1 │ fn read(path: String): Int { throw "{path} is empty" }
  ╰╴                             ───────────────────────
```

## Promise which errors there are

GCSL works out by itself what a function can throw. If others rely on it, write it down with `throws`:

```gcsl
type Error::TooShort = { days: Int }

fn plan(days: Int): String throws Error::TooShort {
    if days < 1 { throw Error::TooShort{ days = days } }
    "every {days} days"
}

try plan(0) catch err { Error::TooShort => "never" }
```

```gcsl result
"never"
```

Now an error of any other \kind in `plan` is a mistake that GCSL reports there, and not in the code that calls it. Put
`|` between several.

## Keep the error

A `try` with no `catch` gives you the value or the error, whichever it was:

```gcsl
fn keep(days: Int) {
    if days < 1 { throw "too short" }
    days
}

for days in [7, 0] {
    let result = try keep(days)
    if result is Error { result.message() } else { "{result} days" }
}
```

```gcsl result
["7 days", "too short"]
```

## What a `try` can't do

A `try` can read names from outside, but not change them, because it might fail halfway. Use the value that it gives:

```gcsl
let mut days = 7
days := try Int.parse("lots") catch days
days
```

```gcsl result
7
```

You also can't `return`, `break` or `continue` out of one.

## Stop everything

`abort "…"` ends the program, and no `catch` can prevent that. Use it when going on would make no sense whoever is
asking.
