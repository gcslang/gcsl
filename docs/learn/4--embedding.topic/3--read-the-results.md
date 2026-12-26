---
title: Read the results
type: how-to
description: Take only the part of a value that you need, turn it into Rust, and call functions that a program gives you.
---

A program's value is worked out [as it's needed](~gcsl/when-code-runs/values-wait-until-needed), and that goes for you
as well. A [`Handle`](gcsl2::Handle) stands for a value, whether or not anyone has worked it out yet.
[`program.root()`](gcsl2::Program::root) is the handle of the whole program's.

The code on this page uses a small helper:

```rust file="/crates/gcsl2/examples/docs/results.rs" region=finish
```

## Take one part

[`Want::Look`](gcsl2::Want::Look) works out one level: that a value is an object, say, and which fields it has, and not
what's in them. [`view`](gcsl2::Handle::view) then shows that level. In an object or a list, each part is another
handle:

```rust file="/crates/gcsl2/examples/docs/results.rs" region=field
```

So you pay only for what you touch, and an error elsewhere doesn't concern you. This program has one that nobody runs
into:

```gcsl file="/crates/gcsl2/examples/docs/settings.gcsls"
```

```rust file="/crates/gcsl2/examples/docs/results.rs" region=one-field
```

A value is worked out once, and every request that needs it afterwards gets the same one.

[`Want::Complete`](gcsl2::Want::Complete) works out everything, down to the last item, so it would fail here.

## Turn it into Rust

[`from_gcsl`](gcsl2::FromGcsl::from_gcsl) works for the same types as [the functions that you
bind](~gcsl/embedding/add-your-own-functions#bind-them):

```rust file="/crates/gcsl2/examples/docs/results.rs" region=convert
```

The value has to be worked out first, as far as the type needs. For a list or a map, that's `Want::Complete`. There's no
conversion to a struct, so take its fields one by one, or make a `BTreeMap` if they all have one type.

## Call a function

A function in a value becomes a [`Callable`](gcsl2::Callable):

```rust file="/crates/gcsl2/examples/docs/results.rs" region=call
```

[`program.handle`](gcsl2::Program::handle) makes an argument from a Rust value. The function gets it as if a program had
passed it, so an `Int` can be given for a `Float`.

If a program passes a function to one of yours, and you want to keep it after you return, declare the parameter
`escaping`, as in `extern fn onChange(escaping run: () -> {}) -> {}`. Take `&OperationCall` as the first argument, and
use [`call.keep(0)`](gcsl2::OperationCall::keep).

## Know whether anything changed

A handle's [`identity`](gcsl2::Handle::identity) stands for the way a value is worked out: its code, and everything that
goes into it. You can ask for it before anything has run:

```rust file="/crates/gcsl2/examples/docs/results.rs" region=identity
```

If it's the same as last time, so is the value, and you can use what you kept. That works between two runs of your
program if `is_portable()` is true. It isn't for anything that came from ordered code or from a function of yours.

[`contents_identity`](gcsl2::Handle::contents_identity) stands for what came out, however it was made. The value has to
be worked out first.

## See what ran

To find out why something is slow, or why it ran at all, use
[`request.run_profiled(&mut profile)`](gcsl2::Request::run_profiled) with an `EvaluationProfile`. It counts what was
worked out at each place in the source. There's an example to try on any script:

```console
$ cargo run -p gcsl2 --example why -- backup.gcsls
```
