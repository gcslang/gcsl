---
title: Add your own functions
type: how-to
description: Let a program call Rust, throw errors that it can catch, and hold values that only you can make.
---

A program that you run can call functions of yours. You declare them in GCSL, so that calls are checked, and bind Rust
code to each.

## Declare them

An `extern fn` has no body. Put it in a file of its own:

```gcsl file="/crates/gcsl2/examples/docs/app.gcsl" title="app.gcsl"
```

Then give that file to programs as a module that they can import. The two paths only exist in memory:

```rust file="/crates/gcsl2/examples/docs/functions.rs" region=declare
```

A program writes `import "app"`, and calls `app.freeSpace("/mnt/backup")`.

A declaration has to say everything, because there's no body to work it out from:

- the type of each parameter and of the result,
- after `throws`, each error that it can throw,
- `->` if it does something, and `:` if it only finds something out. GCSL runs an
  [ordered](~gcsl/when-code-runs/ordered-code) call once, where it's written. Any other call runs when its result is
  needed, or not at all.

> [!IMPORTANT] Mind the `:`
> With a `:`, you promise that nobody can tell whether a call ran. A function that writes a file needs `->`, even if it
> gives a value back.

## Bind them

```rust file="/crates/gcsl2/examples/docs/functions.rs" region=bind
```

The name is the module's, a colon, and the function's. Types are checked when a program loads. If they don't fit the
declaration, or if a program uses a function that you haven't bound, you get an error and no `Program`.

If a program never imports your module, you get a warning for each function that you bound to it. That says nothing
about the program, so you may not want to show it.

| In GCSL | In Rust |
| --- | --- |
| `Bool` | `bool` |
| `Int` | `i64`, or `gcsl2::Int` for any size |
| `Float` | `f64` |
| `String` | `String`. A result can be a `&str` |
| `Bytes` | `Vec<u8>` |
| `List<T>` | `Vec<T>` |
| `T?` | `Option<T>` |
| `{ [String]: T }` | `BTreeMap<String, T>` |
| `{}` | `()`, as a result |
| A function | [`Callable`](gcsl2::Callable), which you can [call](~gcsl/embedding/read-the-results#call-a-function) |
| Anything | `Value`, or [`Handle`](gcsl2::Handle) for one that shouldn't be worked out yet |

A function can take up to eight arguments. An integer that doesn't fit in an `i64` stops the program, unless you declare
that the function throws `Error::InvalidArgument`.

## Throw an error

Return a `Result`, with an error type that says how it looks in GCSL:

```rust file="/crates/gcsl2/examples/docs/functions.rs" region=error
```

[`program.make`](gcsl2::Program::make) makes a value of a type that is declared in GCSL. Here it's the `Error::NoDisk`
from the module. A program can now catch it like any other:

```gcsl file="/crates/gcsl2/examples/docs/backup.gcsls" region=catch
```

## Hand out something of yours

An `extern type` holds Rust data that a program can keep and pass back, and can't look into or make:

```rust file="/crates/gcsl2/examples/docs/functions.rs" region=type
```

`identity` says when two of them are the same thing, and `debug` is what the program sees when it prints one. Methods
are functions with the type's name in front, and get the value first:

```rust file="/crates/gcsl2/examples/docs/functions.rs" region=bind-type
```

## Make them available without an import

If your program has its own file extension, its files can see your functions from the start. Add the extension to the
options, with the declarations as its prelude:

```rust ignore
let options = Options::new().with_extension(Extension {
    name: "backup".into(),
    prelude: Some(include_str!("app.gcsl").into()),
    member: false,
});
```

Bind each function under `prelude.` and the extension, as in `prelude.backup:freeSpace`. `member` says whether these
files share their names with the others in their folder, as `.gcsl` files do, or stand alone.
