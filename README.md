# GCSL 2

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
- `crates/gcsl2-engine`: questions with remembered answers, computed on
  demand, once, and shared between threads, which the front end is being
  rebuilt around. Its module documentation is the design.
- `crates/gcsl2`: the stages run in order, for programs that embed GCSL,
  with loading a file's module and imports through a provisional `Host`,
  reading and parsing files through the engine, on the host's threads if
  it gives a way to run jobs.
- `crates/gcsl2-cli`: the `gcsl2` command.
- `docs/learn`: the Learn documentation, a Trail site of its own. It is not
  merged into the Peios Learn site yet.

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
`target/optimized` (`crates/gcsl2/tests/optimized.rs`). That takes about
17 seconds the first time and after a change to the parser, and under a
second when nothing has changed.
