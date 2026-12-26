---
title: List tests and builds
type: how-to
description: Find the definitions of a kind in a program, read their properties, and run the ones you want.
---

A test runner or a build tool has to find what people wrote for it. Give them [a
kind](~gcsl/tests-builds-and-other-kinds/declare-a-kind) to write with, and list its definitions.

## Supply the kind

```gcsl file="/crates/gcsl2/examples/docs/runner.gcsl" title="runner.gcsl"
```

```rust file="/crates/gcsl2/examples/docs/definitions.rs" region=kinds
```

Somebody can now write tests:

```gcsl file="/crates/gcsl2/examples/docs/weeks.gcsls"
```

## List and run them

```rust file="/crates/gcsl2/examples/docs/definitions.rs" region=list
```

```text result
whole_week: ok
one_day has runner:timeout { seconds = 300 }
one_day: assertion failed: weeks(1) == 0
  weeks(1) is 0.14285714285714285
```

Listing runs nothing, so you can choose first. Each entry has:

| Part | What it holds |
| --- | --- |
| [`kind_key`](gcsl2::DefinitionEntry::kind_key) | The module that has the kind, and the kind's name. It stays the same however people import it |
| [`member`](gcsl2::DefinitionEntry::member) | For [a kind that goes with an enum](~gcsl/tests-builds-and-other-kinds/declare-a-kind#one-kind-for-each-member-of-an-enum), which member |
| [`definition`](gcsl2::DefinitionEntry::definition) | The `name`, the `directory`, the `place` in the source, and the `properties()` |
| [`callable`](gcsl2::DefinitionEntry::callable) | The definition itself. Calling it calls the kind, which decides what to do with the body |

[`definitions()`](gcsl2::Program::definitions) covers the folder of the file that you loaded, or only that file if it
stands alone. Use [`definitions_in(folder)`](gcsl2::Program::definitions_in) for another folder that the program loaded.
Definitions inside objects aren't listed.

## Run only what changed

`callable.handle().identity()` stands for the definition and everything that it uses. If a test passed and its identity
is the same as then, it would pass again, as long as it does nothing [ordered](~gcsl/when-code-runs/ordered-code). The
properties don't count, so a new timeout doesn't change it.
