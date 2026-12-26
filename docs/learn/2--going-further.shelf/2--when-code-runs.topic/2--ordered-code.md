---
title: Ordered code
type: concept
description: Mark a function that does something to the world outside, and know when it will run.
---

Printing a line, writing a file and starting a command have to happen, once each, in the order that you wrote them. That
\kind of code is **ordered**. A function that does any of it has `->` after its parameters:

```gcsl
fn report(folder: String) -> {
    print("Checking {folder}")
    print("Done")
}

report("Pictures")
report("Music")
```

```text result
Checking Pictures
Done
Checking Music
Done
```

The result's type goes after the arrow, if you write it: `fn count(folder: String) -> Int { … }`. Without an arrow, it
goes after a colon.

## The arrow is a promise

If you forget it, GCSL tells you, so you can rely on its absence:

```gcsl compile_fail
fn report(folder: String) { print("Checking {folder}") }

report("Pictures")
```

```text result
error: this is ordered, but `report` is not declared ordered
  ╭▸ example.gcsls:1:29
  │
1 │ fn report(folder: String) { print("Checking {folder}") }
  │    ┬─────                   ━━━━━━━━━━━━━━━━━━━━━━━━━━
  │    │
  │    `report` is declared here, with no `->`
  │
  ╰ note: a definition is unordered unless it is declared with `->`, and unordered code cannot do anything ordered
help: declare `report` ordered
  ╭╴
1 │ fn report(folder: String) -> { print("Checking {folder}") }
  ╰╴                          ++
```

A function without an arrow never prints, writes, or starts anything, and neither does anything that it calls. You can
call it, skip it or call it twice, and nothing outside notices.

The top level of a script needs no mark. It can do both \kinds of thing.

## When it runs

An ordered call runs where it's written, whether or not anybody uses the result:

```gcsl
fn ask(question: String) -> { print(question); 7 }

let _first = ask("How many days?")
let second = ask("How many copies?")
second
```

```text result
How many days?
How many copies?
7
```

Compare that with [an ordinary function](~gcsl/when-code-runs/values-wait-until-needed), where the first call would
never have happened.

- Inside a bigger expression, ordered calls run first, from left to right.
- In an `if` or a `match`, only the chosen branch runs.
- In a loop, they run each time round.
- A function that is written but not called runs nothing.

## Pass ordered code to a function

A parameter that takes a function says whether that function may be ordered. `(Int): Int` takes only one that isn't, and
`(String) -> {}` takes either:

```gcsl
fn each(folders: List<String>, visit: (String) -> {}) -> {
    for folder in folders { visit(folder) }
}

each(["Pictures", "Music"], folder => print("Copying {folder}"))
```

```text result
Copying Pictures
Copying Music
```

Built-in methods such as `map` and `filter` take ordered functions too. They then go through the whole list at once, in
order, instead of waiting to be asked.

## Keep the two apart

A program is easiest to work with when most of it is ordinary functions that decide what to do, and a few ordered lines
at the end do it. The first part can be read, checked and reused without anything happening.
