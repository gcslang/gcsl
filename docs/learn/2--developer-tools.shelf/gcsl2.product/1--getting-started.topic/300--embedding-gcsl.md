---
title: Embedding GCSL
type: concept
description: Load a program in a Rust host, bind its operations, and
  request the values your application needs.
related:
  - gcsl2/language/extern-declarations
  - gcsl2/language/kinds
  - gcsl2/language/properties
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
    Bindings, Load, MemoryHost, Options, Program, Sequential, Stop, View, Want,
};

let mut bindings = Bindings::standard();
bindings.function("inventory:processorCount", || 8_i64);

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
the source. Loading checks the Rust function's argument and result
types against the declaration. It also reports a missing implementation
at each use of the operation. An unused operation can stay unbound.

A typed function can take up to eight GCSL arguments. Each argument and
result has a Rust type that stands for a GCSL type:

| GCSL type | Rust types |
| --- | --- |
| `Bool` | `bool` |
| `Int` | `i64`, for an integer within its range, or `Int` |
| `Float` | `f64` or `Float` |
| `String` | `String` or `Arc<str>`, and `&str` as a result |
| `Bytes` | `Vec<u8>` or `Arc<[u8]>`, and `&[u8]` as a result |
| `List<T>` | `Vec<T>`, where `T` is a type in this table |
| `T?` | `Option<T>` |
| `{ [String]: T }` | `BTreeMap<String, T>` |
| `{}` | `()`, as a result |
| An `extern type` | `Arc<T>` for the Rust type `T` bound to it |
| A callable | `Callable`, as an argument |
| Anything | `Value`, or a `Handle` as an argument |

A `Vec<u8>` is `Bytes`, not a list of integers: `u8` stands for no GCSL
type of its own. The request prepares only what each conversion needs.
For example, a `Vec<Handle>` gives you the list's items so you can
request individual ones later.

For a GCSL `Range`, `Value::range_parts()` gives the written bounds
and the signed step. When you inspect a handle, match `View::Range`
for a step of one and `View::SteppedRange` for other steps. The latter
gives you the bounds in `bounds` and the step through `by()`. To supply
a range, call `Range::stepped` with an `Int`. A step of zero gives
`None`.

For a type value, `Value::Type` holds an `RtType`. If you match
`RtType::Callable`, the callable's `written` field is a
`WrittenSignature`. Use Rust's `Display` to write the signature to a
stream. It can contain many copies of the same record type. Borrowing
the signature as a `&str` builds and keeps the whole string.

A Rust type can be narrower than the declared one: an `i64` can't hold
every `Int`. If an argument doesn't convert, the call throws
`Error::InvalidArgument`, with the parameter's name and the reason, when
the `extern fn` declares that it throws it. Otherwise the request
aborts, naming the argument. Declare the error if programs should be
able to catch it.

Bind a raw `Operation` with `Bindings::operation` when the callback
needs direct control over handles and answer conversion.

## Supply standard streams

Start with `Bindings::standard()` to give the program the same `print`,
`eprint` and `debug` behavior as `gcsl2 run`. To direct the streams to
your own sinks, pass two Rust writers to `Bindings::standard_with_writers`.
Both constructors give the program an empty input stream. Use
`Bindings::standard_with_streams(input, output, errors)` with a Rust
`BufRead` and two writers to supply all three streams.
Writes flush before the callback returns.
If formatting or writing throws an error, `print` and `eprint` abort with
it. A host can call `Failure::is_abort()` to recognize the abort and
read the original error from `Failure::error`.

A program can import `"io"` to choose a writer explicitly. To provide
your own `io` module, point `Files::replace_standard` at its directory
and bind any operations it declares and uses. The loader checks the
replacement against the bundled module's public declarations. Each
keeps its type, and each operation stays ordered or unordered as the
bundled one is, though it can throw fewer errors. The prelude and the
rest of the program use the same replacement.

Use `Bindings::system(arguments)` only when you trust the script and all
of its imports with the same access as the command line. This gives the
program the host's standard streams, environment, file system access,
and permission to run other programs.
The argument vector
contains strings after the program name, which the script can read
through `env.args()`.

Scripts can still name a file or directory without any host access.
Calling an unbound operation directly is a load error. If a bundled
library method calls it internally, the call fails when the method
runs. A host that uses `defer_all()` receives the call in either case.

## Request a value

A `Program` can serve requests on several host threads. Each request
runs on one thread at a time and invokes callbacks on that thread. You
can move a stopped request to another thread.

`Want::Look` computes one level. If the value is an object, its view
gives the fields as handles. Request only the fields you need.
`Want::Complete` computes the entire value and all its parts. Calling
`Handle::view` reads what a request already computed.

Use `Handle::ty()` to inspect a field's static type without computing
its value. A view includes only the fields present. For example, given
`{ port?: Int; [Int]: String }`, the handle for `port` has type `Int`
when present, and an integer key gives a handle of type `String`. A
listed field takes precedence over a catch-all. An unlisted field has
the union of the types for its matching keys, or `Any` if the type at
the request boundary gives no information about it.

`Handle::identity()` gives a fingerprint of how a value was made. It
works before a request and gives the same answer after evaluation.
A value made by ordered code, such as the result of an ordered call,
has a fingerprint of its own, because running the same code again can
give a different value.
`Handle::contents_identity()` gives a fingerprint once the outer value
has been computed. It uses the made identities of any parts, so those
parts can be requested later without changing the fingerprint. For
example, a compiler callback can request a source string and use its
contents identity to reuse a compilation when the text is unchanged.

Another load of the same program, in this process or another, gives
the same identity to the same value, so a host can keep identities
between runs. `Identity::is_portable()` says whether an identity is one
of these. An identity isn't portable if the value was made by ordered
code, or by code that calls an operation a host answers, since another
load can answer differently. Such an identity is never equal to one
that another load gives. A value a host gave is identified by its
contents, so the contents identity of a source string that a host read
is portable, even though the read was answered by a host.

## Find out why a value ran

Pass an `EvaluationProfile` to `Request::run_profiled` to see which lazy
values began computing. You can do this with a request for one field.
The profile never asks for other fields to explain that one.

```rust
let mut profile = gcsl2::EvaluationProfile::default();
let stop = request.run_profiled(&mut profile);
for site in profile.sites() {
    let file = program.sources().file(site.place.file);
    println!("{} {:?} {:?} {}", file.name(), site.place.range, site.event, site.count);
}
```

After a wait, pass the same profile when you resume. Each site counts
one kind of event at one source location. `Started` and `Step` count new
computations, with guards and ordered steps counted under `Step`.
`Reused` counts reads that found a computed value at a known source
location. `HostCall` counts calls sent to the host and `Pending` counts
answers still pending when received. A repeated wait adds no new call.

Look at `site.chain` for the reads and calls that led to the first
occurrence, starting with the nearest. A site can have several causes.
The sample keeps up to 32 steps and holds no values. By default the
profile keeps 4,096 sites in order of first observation. Use
`EvaluationProfile::new(limit)` to choose another limit and
`profile.omitted()` to see how many events fell outside it.

From the repository root, run `cargo run -p gcsl2 --example why` to
see which fields of a sample object get computed. Pass a standalone
script path after `--` to see a profile for that script. The example
shows file names, line numbers, byte columns, and short excerpts from
the source. It stops at the first batch of unanswered host calls.

## Answer an operation

A typed callback can give a value, return a declared error through
`Result<T, E>` and `IntoError`, or return a pending result. When the
program loads, the loader checks each typed binding against its `extern
fn` declaration. Each parameter and result type says what it accepts or
gives with a `HostType`, such as `HostType::Int` or
`HostType::List(Box::new(HostType::String))`. To take a type of your
own, implement `FromGcsl` and describe it the same way. A result of
`Value` is `HostType::Unchecked`: it's checked when it's given, not
when the program loads. Add
`&OperationCall` as its first parameter to read the source location or
create a pending answer. Keep the `Fulfil` from
`OperationCall::pending` until the work is ready. It can give the answer
once, from any thread.

A request that needs a pending result returns `Stop::Waiting`. Each
demand gives the call's identifier and its place in the source. The
demands include the ordered calls the program went on ahead of, since
their answers can still fail the request.
`Demand::on_settled` lets the host schedule another run when an answer
arrives. Dropping the request leaves shared work available to other
requests.

When several answers are ready, give them together before running the
request again. Each stop reports all the calls the request still needs.
Don't wait for a whole batch to finish before resuming, since some work
might depend on the request making progress.

A handle keeps its program alive. A binding that keeps a handle of its
own program, such as a closure that captures one, keeps the program, and
so the binding, alive for good. Keep such a handle outside the bindings,
or let it go once the requests that need it are done.

For ordered operations, read `OperationCall::order` and perform the work
in increasing sequence number on each main line. Numbers start at zero
on each line. The first demand in `Stop::Waiting` can be a later call
whose result the program needs now. How many calls the program issues
before it stops can vary.

The program's top-level work has a main line
of its own, which every request that runs part of it shares, so its
calls stay in order when a second request takes up the work of one that
stopped. Each request's own work, such as a `Want::Call`, has the
request's line. After a stop, `Request::overtaken` gives the calls that
an earlier failure overtook. A call of the top-level work is given to
the first request that stops after the failure is known. Skip those
calls. Once you give a call an error or a failure, run the request
again. If it was waiting for a call that the failure overtook, it goes
on from the failed call instead, as the program would have, so it never
waits for a call you skip.
Once a `catch` handles the failure, calls issued during recovery can run
even if the host already reported another failure for an overtaken call.

## Find a test and run it

A test runner can list the [definitions of a kind](~gcsl2/language/kinds)
before deciding which tests to run. `Program::definitions()` gives one
entry for each top-level declaration written with a kind, such as
`test boots()`. Reading the entries performs no host operations. Calling
one runs its kind, which decides what to do with the body.

This runner reads a test's timeout, then asks to run it. With
`Bindings::nothing()`, the request stops at the call to `boot`.

```rust
use std::sync::Arc;

use gcsl2::{Bindings, Load, MemoryHost, Options, Program, Sequential, Stop, Want};

let loaded = Program::load_text(
    Load {
        files: Arc::new(MemoryHost::new()),
        options: Options::new(),
        module_name: Some("suite"),
        jobs: &Sequential,
        bindings: Bindings::nothing(),
    },
    "tests.gcsls",
    r#"
property timeout(seconds: Int)
defkind test<R>(_name: String, body: () -> R) -> R { body() }
extern fn boot() -> Bool
#[timeout(30)] test boots() { boot() }
"#,
);
let program = loaded.program.expect("a checked program");
let entry = program.definitions()
    .find(|e| &*e.kind_key == "suite:test" && &*e.definition.name == "boots")
    .expect("the boot test");
let (key, value) = &entry.definition.properties()[0];
assert_eq!(&**key, "suite:timeout");
assert_eq!(value.to_string(), "{ seconds = 30 }");

let mut request = program.request(Want::Call {
    callable: entry.callable,
    args: vec![],
});
assert!(matches!(request.run(), Stop::Waiting(_)));
```

`kind_key` names the module that declared the kind, even when a test
uses a kind imported from a library. It contains only the kind's name
if that module has no name. For a keyed kind such as `Tool::C gcc()`,
`kind_name` is `Tool` and `member` holds the runtime type of `Tool::C`.
The definition's `place` points to its name. Its [properties](~gcsl2/language/properties)
have their arguments as objects. A repeated property gives a list of
those objects in source order.

The listing covers the files merged into the loaded file's directory,
or only the file if it stands alone. It includes declarations private
to a file. Two such declarations can have the same name, so use their
places to tell them apart. Ordinary functions, imports, re-exports, and
definitions inside objects don't add entries.

To list a library or another loaded directory, pass its directory path
to `Program::definitions_in`. This reads no new files. An unknown path
gives an empty iterator. A standalone script contributes no entries to
the directory that contains it.

## Run a callable from the host

Accept a `Callable` argument to run GCSL code from a callback.
`Want::Call` takes the callable and a vector of argument handles and
requests one level of the result. Use `Program::handle` to turn a Rust
value converted to `Value` into an argument. Each argument is converted
to its parameter's type, as a call written in GCSL converts it: an `Int`
given for a `Float` becomes a `Float`, and an object loses the fields its
parameter doesn't have.

When a host calls a function that takes a callback, it receives the
function's declared result. The runtime handles any binding updates
separately. If the host supplies a callback as an argument or an
operation's answer, its parameters and result must fit the expected
callable type.

Keep the concrete type of a generic function you want the host to call.
For example, either of these fields can supply a callback that takes
and returns an `Int`.

```gcsl
fn identity<T>(x: T): T { x }
let typed: (Int): Int = identity<Int>
let wrapped: Any = (x: Int) => identity<Int>(x)
{ typed = typed; wrapped = wrapped }
```

Storing `identity<Int>` directly in an `Any` loses the type argument.
If the host needs that signature, the request fails. In the second
field the lambda itself has a concrete signature, so the host can
check it even through `Any`.

A host that forwards a generic callback can return its original handle
with `Answer::Handle` or `Fulfil::handle`. Keep the concrete type in
both the argument and the result of the operation. For example, the
host can return its argument unchanged in this call.

```gcsl
fn identity<T>(x: T): T { x }
extern fn echo(escaping f: (Int): Int): (Int): Int
echo(identity<Int>)(4)
```

Supply values of the selected type for generic parameters. A host can
give `identity<Float>` an integer, which becomes a float. For
`identity<[Float]>`, supply a list of floats. The generic body has no
conversion for the individual elements of a list supplied as `T`.

Use a raw `Value` for fully computed data. The receiving program checks
object keys as well as fields, including the types of any marked values.
An object that declares a test or another definition of a kind carries
executable code even if all its visible fields are data. Keep its
original handle and pass it within the same program. An operation can
return that handle with `Answer::Handle` or `Fulfil::handle`.

After inspecting the callable, use `Callable::is_pure` to ask whether
the checker can guarantee that calling it needs no host. A callable
that invokes an unspecified callable argument needs that argument's
purity to be known at the call site.

Declare a callable parameter `escaping` if the host needs to keep it.
`OperationCall::keep` gives the host a callable it can run later. For a
call-only parameter, run the request while its callback is active, or,
for a call that `Bindings::defer_all` recorded, until the call is
answered.

Use `Program::make` with the declaration's name and payload to make an
unsealed distinct type or error member. For an `extern type`, bind its
Rust data type with `Bindings::extern_type` and pass its data in an
`Arc`. The typed conversion uses that binding to wrap the data.

## Inspect a program without performing operations

Load with `Bindings::nothing()` to leave host operation answers pending.
The prelude's `debug` passes its argument through silently. You can look
at an object and request its pure fields. A request for a field that
needs a host answer gives a demand that locates the call in the source.

Use `Bindings::defer_all` to combine callbacks for operations you can
answer with pending answers for the others. `Demand::deferred_call`
gives the arguments and operation of an unbound call for inspection.
A callable among them that the call can only call can be run, with
`Want::Call`, until the call is answered.
Use `Demand::take_fulfil` to take the once-only answer token when you
are ready to perform the call.
