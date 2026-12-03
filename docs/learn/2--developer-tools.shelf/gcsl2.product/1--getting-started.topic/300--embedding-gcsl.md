---
title: Embedding GCSL
type: concept
description: Load a program in a Rust host, bind its operations, and
  request the values your application needs.
related:
  - gcsl2/language/extern-declarations
  - gcsl2/language/when-values-are-computed
  - gcsl2/language/imports-and-exports
---

Embed GCSL in a Rust application to let users write configuration or
describe work that your application performs. Load their program once
with the `gcsl2` crate, then request the values your application needs.

## Load a program

The host supplies source files through `Files` and implementations
through `Bindings`. A binding uses the form `module:name`. An imported
module takes the name that first resolved to its directory. For the
starting module, use `Load::module_name` to supply a name, or write
`:name` when the module has no name.

For example, an inventory application supplies a processor count to a
configuration program. The operation follows its declaration in the
source. The host supplies the count in the bound callback.

```rust
use std::sync::Arc;

use gcsl2::{
    Answer, Bindings, Int, Load, MemoryHost, OperationCall, Options,
    Program, Sequential, Stop, Value, View, Want,
};

let mut bindings = Bindings::new();
bindings.operation("inventory:processorCount", |_: &OperationCall<'_>| {
    Answer::Value(Value::Int(Int::from(8)))
});

let loaded = Program::load_text(
    Load {
        files: Arc::new(MemoryHost::new()),
        options: Options::new(),
        module_name: Some("inventory"),
        jobs: &Sequential,
        bindings,
    },
    "inventory.gcsls",
    "extern fn processorCount(): Int\nprocessorCount()",
);
let program = loaded.program.expect("a checked program");
let mut request = program.request(Want::Look(program.root()));
let Stop::Finished(Ok(handle)) = request.run() else {
    panic!("expected the processor count");
};
let Some(View::Int(count)) = handle.view() else {
    panic!("expected an integer");
};
assert_eq!(count.to_i64(), Some(8));
```

Read `Loaded::diagnostics` with `Loaded::sources` to show problems in
the source. Loading reports a missing implementation at each use of the
operation, including uses that a request might never reach. An unused
operation can stay unbound.

## Request a value

A `Program` can serve requests on several host threads. Each request
runs on one thread at a time and invokes callbacks on that thread. You
can move a stopped request to another thread.

`Want::Look` computes one level. If the value is an object, its view
gives the fields as handles. Request only the fields you need.
`Want::Complete` computes the entire value and all its parts. Calling
`Handle::view` reads what a request already computed.

## Answer an operation

A callback can give a value, throw an error declared by the operation,
or return a pending result. Use `OperationCall::pending` to obtain the
pending answer and its `Fulfil`. Keep the `Fulfil` until the work is
ready. It can give the answer once, from any thread.

A request that needs a pending result returns `Stop::Waiting`. Each
demand gives the call's identifier and its place in the source.
`Demand::on_settled` lets the host schedule another run when an answer
arrives. Dropping the request leaves shared work available to other
requests.

For ordered operations, use the call's main line and sequence number to
perform the work in order. After a stop, `Request::overtaken` gives the
calls that an earlier failure overtook on that request's line. Skip
those calls.

## Inspect a program without performing operations

Load with `Bindings::nothing()` to leave every operation's answer
pending. You can look at an object and request its pure fields. A
request for a field that needs a host answer gives a demand that locates
the call in the source.

Use `Bindings::defer_all` to combine callbacks for operations you can
answer with pending answers for the others. `Demand::deferred_call`
gives the arguments and operation of an unbound call for inspection.
