---
title: Limits
type: reference
description: What GCSL can't do yet, what it never will, and how large things can get.
---

These are the limits of the version that these pages describe. A later one may remove some of them.

## Not there yet

- **The language can change.** GCSL has no release, so [note which commit you built](~gcsl/getting-started/install-it).
- **No way to get libraries.** You [copy them into place](~gcsl/projects/use-a-library) yourself, and you can only
  import a library's top folder.
- **No test runner.** You can [write tests](~gcsl/tests-builds-and-other-kinds/write-a-definition), but the `gcsl2`
  command doesn't look for them.
- **`parallel` doesn't make a script faster.** It [allows work to
  overlap](~gcsl/when-code-runs/cleanup-and-parallel-work), and `gcsl2 run` still does one thing at a time.
- **No calendar and no time zones.** [Time](~gcsl/standard-modules/time) has instants and durations only.
- **Nothing for networks.** [Run a command](~gcsl/scripts/run-a-command) such as `curl`.

## Not checked before the program runs

- **Whether an item is there.** Apart from the plainest cases, `list[9]` and `object["name"]` are found out when they
  run. Use `get` if you aren't sure.
- **Some misspelt fields.** An extra field is reported in an object that you write in a call, or in `Name{ … }`.
  Elsewhere, as in `plan: Plan = { … }`, it's dropped. So if `Plan` has a `days?: Int`, a `day = 3` there goes
  unnoticed.
- **An import that finds nothing.** You hear about it only once something uses the name.
- **Whether the items of a mixed list can be sorted.** `[1, "a"].sort()` fails while it runs.
- **What a file or a command gives you.** [Give `json.parse` a type](~gcsl/scripts/json-and-toml), and it's checked
  right there.

## How large things can get

| Thing | Limit |
| --- | --- |
| A whole number | 1,048,576 bits, which is about 315,000 digits |
| A `Float` | 64 bits, so about 16 digits, and up to about 1.8 × 10<sup>308</sup> |
| Text made by `repeat`, `padStart` and the like | 64 MiB |
| Functions that call each other | 100,000 deep |
| Brackets, blocks and calls inside each other | 512 deep in a file, and fewer for calls, loops and `if` |
| JSON and TOML | 128 deep |

There's no limit on how long a program runs or how much memory it uses. Something that never ends has to be stopped from
outside, with <kbd>Ctrl</kbd>+<kbd>C</kbd>.

## Not a sandbox

A script run by `gcsl2` can do whatever you can: it can read your files and start any command. Only run one that you
trust. `gcsl2 check` doesn't run anything, so it's safe for any file.
