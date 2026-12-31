# GCSL 2

Cargo fetches the query, source, syntax and editor crates from a pinned [Langwright revision](https://github.com/gcslang/langwright/tree/bd43fcc7e517e496c57e6b99278f3391a52b3c09). Run `cargo fetch --locked` before building offline.

A from-scratch redesign of GCSL, the scripting and configuration language
that pekit and Provium are written in. It is developed beside GCSL until it
can replace it, and is designed in small sessions interspersed with
implementation. The design is recorded on Acta task PEI-1807.

So far the language has integers of any size, floats, booleans, strings,
`none`, lists and ranges; bindings, which can be made changeable and can
take values apart; blocks, which give objects; `if`, `match`, `for` and
`while`; functions, lambdas and trailing blocks, including functions in
objects; written types with unions, literal types, tuples, object types,
types for other fields, callable types and narrowing; type declarations,
generic functions, distinct types, ascriptions, enums and implicit enums;
types as values; traits, `impl` blocks and methods, with a prelude written
in GCSL; objects whose keys can be any value that can be compared, and
which can be compared; failure, with `throw`, `try` and `catch`,
`assert`, and the errors each definition can throw inferred; and modules,
directories with a `mod.gcsl` marker file whose files share a scope, with
`import` and `export`, private names, dotted declarations, sealed types,
and `impl`s found where they are in scope. Values are computed only when
something needs them, including in branches, loops, calls that change
bindings and other files, and a failure is still handled where its code is
written.

```console
$ gcsl2 run -e 'width = 3; height = 4; area = width * height'
{ width = 3; height = 4; area = 12 }
$ gcsl2 run -e 'for name in ["zlib", "curl"] if name != "curl" { "lib{name}.so" }'
["libzlib.so"]
$ gcsl2 run -e 'fn area(width: Int, height = 2) { width * height }; area(3)'
6
$ gcsl2 run -e 'impl Int { fn twice(): Int { this * 2 } }; 21.twice()'
42
$ gcsl2 run -e 'let xs: List<Int> = [1, 2]; try xs[5] catch err { Error::IndexOutOfRange => 0 }'
0
$ gcsl2 run build/pkgs/curl/package.gcsl
{ name = "curl"; label = "curl-1.0"; needs = ["zlib-1.0"] }
```

## Layout

- `crates/gcsl2-diagnostics`: what the language reports about a program,
  and where, with a renderer for terminals.
- `crates/gcsl2-syntax`: the lexer, and a parser that builds a lossless
  syntax tree and recovers from errors.
- `crates/gcsl2-check`: the type checker, which lowers syntax trees to
  programs.
- `crates/gcsl2-runtime`: values, the programs the checker produces, and
  the evaluator that runs them.
- `crates/gcsl2-engine`: questions with remembered answers, their
  dependencies and revisions, shared across requests and threads.
- `crates/gcsl2`: the embedding API, including the host, loader, checker
  queries, reusable analysis session and requests for lazy values.
- `crates/gcsl2-lsp`: the language server and its editor workers.
- `crates/gcsl2-cli`: the `gcsl2` command.
- `docs/learn`: the documentation, a product on the Peios Learn site.
- `docs/learn-old`: the pages it replaces, kept until it covers them.

## How the stages fit together

The current entry points are as follows.

- **Run a file.** The [front end](crates/gcsl2/src/checked.rs) asks the
  engine for declarations and definition answers. The checker normally
  checks top-level statements in place and links the fragments into a
  runnable program. The [runtime](crates/gcsl2-runtime/src/eval.rs)
  evaluates requested values and can suspend while awaiting the host.
- **Check a module.** The same front end can schedule independent units
  and definitions with the host's jobs. It needs diagnostics only, so it
  skips linking. Statements without independent answers run through the
  in-place checker.
- **Analyze for tools.** A [session](crates/gcsl2/src/session.rs) also
  records symbols, types and source locations. Module analysis checks
  statements in place. It can reuse an unchanged snapshot or, after
  [eligible edits to function bodies or binding values](crates/gcsl2-check/src/reuse.rs), answers from
  units outside the edit's dependency closure. Declaration changes and
  uncertain dependencies fall back to fresh checking.
- **Serve an editor.** The [semantic worker](crates/gcsl2-lsp/src/semantic/worker.rs)
  owns the active program's session. It applies unsaved text and disk
  notifications and shares current analyses with diagnostics. Readers
  keep the source map belonging to their analysis. Symbol numbers are
  local to an analysis, and file numbers are local to a session.

## Use

```sh
cargo run -p gcsl2-cli -- run program.gcsl
cargo run -p gcsl2-cli -- run -e '1 + 2 * 3'
cargo test
```

Snapshot tests use [insta](https://insta.rs); after an intended change to a
syntax tree or a diagnostic, review the new snapshots with `cargo insta
review`.

`cargo test` also runs the tests that hold each stage to its stack again
with optimizations, as real builds are, through `cargo test --release` in
`target/optimized` (`crates/gcsl2/tests/optimized.rs`).

## Measuring changes

Use a release build for timings. These commands generate a fresh fixture
in the build directory. Pick an unused directory for each new fixture.

```sh
cargo build --release --locked -p gcsl2-cli
python3 tools/bench.py target/release/gcsl2
python3 tools/bench.py --suite unions target/release/gcsl2
python3 tools/bench.py --suite effects target/release/gcsl2
python3 tools/bench.py --suite definitions target/release/gcsl2
python3 tools/bench.py --suite imports target/release/gcsl2
python3 tools/bench.py --suite strings target/release/gcsl2
python3 tools/bench.py --suite arguments target/release/gcsl2
python3 tools/bench.py --catalogue ../pkgs target/release/gcsl2
RUSTFLAGS="--cfg gcsl2_uncounted" cargo build --release --locked -p gcsl2 --examples
target/release/examples/scale gen "$PWD/target/m1000" 1000
target/release/examples/session "$PWD/target/m1000" 1 10
python3 tools/bench_lsp.py --member target/m1000/pkgs/p0500/a.gcsl target/release/gcsl2
python3 tools/bench_lsp.py --grid 1000 target/release/gcsl2
python3 tools/bench_lsp.py --packages 250 target/release/gcsl2
python3 tools/bench_lsp.py --packages 250 --shared target/release/gcsl2
python3 tools/bench_lsp.py --wide-fields 3200 target/release/gcsl2
python3 tools/bench_lsp.py --references 6000 target/release/gcsl2
python3 tools/bench_lsp.py --diagnostics 300 target/release/gcsl2
target/release/examples/diagnostics
target/release/examples/host 8000 1600 3
target/release/examples/churn same
target/release/examples/churn new
```

Both Python scripts take a second executable for alternating comparisons
and check their results. The default suites cover records and lists.
The unions suite includes records that repeat values in every column,
with both literal and wider fields. The definitions suite compares
independent functions, call chains in both declaration orders and a
shallow recursive group. The merged case adds a field in another file.
The captured case reads a directory field at the bottom of the chain,
so the checker needs the directory's statements to check those functions.
The arguments suite keeps the total number of arguments roughly constant
while varying the number of parameters in positional and named calls.
The imports suite compares files sharing one private import name with
files that each give the same library a distinct name.
The strings suite builds individual paths, accumulates the same text
with interpolation and concatenation, and reads Unicode and byte slices.
The effects suite checks independent files and a chain of dependencies,
comparing all diagnostics across runs.

With a Peios package catalogue checkout, `--catalogue` samples package
names, literal versions (or `local`) and quoted keys as stand-ins for
dependencies. It generates GCSL 2 data, both in one script and spread
across imported directories. It checks the entire result with inferred
and annotated types. It also checks field order, projections, membership,
lookups and every version in an object keyed by package and ordinal.
It never executes a recipe. Use the same catalogue revision for comparisons.

The editor benchmark uses JSON-RPC over stdio. Add `--watched` to exercise
file watcher registration. The grid workload times opening a file through
the first hover, then checks the definition sites and literal choices
offered for a field.
The package workload creates independent pairs of library and application
directories. It edits a library's version in memory and checks that a hover
in its importer shows the new literal after each edit. Add `--shared`
to compute releases with a function visible to every package.
Add `--open-all` to open every recipe as an editor buffer before querying.
The wide-fields workload checks hover, definitions and completion for
inferred and annotated objects.
The references workload verifies UTF-16 positions in the first and
repeated semantic token responses for a long line of Unicode text.
The diagnostics workload opens unsaved scripts, separate modules and
members of a single module in turn. It measures time through the last
diagnostic notification, including the server's pause after edits.

The two churn processes report resident memory on Linux. Run the session
example separately with `--features count-computations` to see how many
definitions were checked and reused. `ReusedUnitStatements` counts nonempty
units whose top-level statements were skipped. Keep instrumentation out
of timing comparisons.
