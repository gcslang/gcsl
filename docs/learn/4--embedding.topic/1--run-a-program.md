---
title: Run a program
type: how-to
description: Load GCSL from a Rust program, show its mistakes, and get its value.
---

These pages are for Rust programmers whose own program should read GCSL, as settings or as scripts. To write GCSL, start
with [the basics](~gcsl/getting-started). The [Rust API reference](~gcsl/api) describes
each type and function.

Add the `gcsl2` crate:

```toml title="Cargo.toml"
[dependencies]
gcsl2 = { git = "https://github.com/gcslang/gcsl" }
```

> [!WARNING] This interface will change
> The crate has version 0.0.0, and how a program supplies files and libraries is provisional. Your `Cargo.lock` keeps
> you on one commit until you run `cargo update`.

## Load it

```rust file="/crates/gcsl2/examples/docs/run.rs" region=imports
```

```rust file="/crates/gcsl2/examples/docs/run.rs" region=load
```

Loading reads the code and checks it, and runs nothing. You get a [`Program`](gcsl2::Program) if there were no errors.
The diagnostics hold the errors and the warnings, and `render` writes them just as the `gcsl2` command does. With
`Color::Always`, it adds colours for a terminal.

| In `Load` | What it is |
| --- | --- |
| [`files`](gcsl2::Load::files) | Where imports come from. A [`MemoryHost`](gcsl2::MemoryHost) starts with no files |
| [`options`](gcsl2::Load::options) | Extra file extensions, if you want your own |
| [`module_name`](gcsl2::Load::module_name) | A name for the code you load, which matters if it [declares functions of yours](~gcsl/embedding/add-your-own-functions) |
| [`jobs`](gcsl2::Load::jobs) | How to use several threads for checking. `Sequential` uses one |
| [`bindings`](gcsl2::Load::bindings) | What the program may do |

## Decide what it may do

A program can reach nothing but what you give it:

| Start with | The program can |
| --- | --- |
| [`Bindings::new()`](gcsl2::Bindings::new) | Only work things out |
| [`Bindings::standard()`](gcsl2::Bindings::standard) | Print to your standard output and standard error |
| [`Bindings::standard_with_writers(out, err)`](gcsl2::Bindings::standard_with_writers) | Print to wherever you say |
| [`Bindings::system(arguments)`](gcsl2::Bindings::system) | Do all that `gcsl2 run` can: read and write files, and run commands |

Only use `system` for code that you trust. In all cases you can [add functions of your
own](~gcsl/embedding/add-your-own-functions).

> [!CAUTION] There's no limit on time or memory
> A loop that never ends keeps `run` from returning, and nothing can interrupt it. For code that you don't trust, run
> GCSL in a separate process that you can stop.

## Ask for its value

Nothing in the program runs until you ask for something. A **request** says what you want:

```rust file="/crates/gcsl2/examples/docs/run.rs" region=ask
```

[`Want::Complete`](gcsl2::Want::Complete) works out the whole value, and [`from_gcsl`](gcsl2::FromGcsl::from_gcsl) turns
it into a Rust type. [Read the results](~gcsl/embedding/read-the-results) has more on both.
[`Stop::Waiting`](gcsl2::Stop::Waiting) can only happen if a function of yours [answers
later](~gcsl/embedding/answer-later).

```rust file="/crates/gcsl2/examples/docs/run.rs" region=main
```

## Load files from the disk

For code that is in files, or that imports others, write a type that finds them. The language never looks at the disk by
itself:

```rust file="/crates/gcsl2/examples/docs/run.rs" region=disk
```

`find_module` gets the name of a library, as in `import "github.com/ada/words"`, and gives its folder. Return `None` if
you don't have it.

```rust file="/crates/gcsl2/examples/docs/run.rs" region=file
```

If the file is [in a project](~gcsl/projects/split-a-project-into-files), it sees the names around it.
