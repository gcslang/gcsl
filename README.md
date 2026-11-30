# GCSL 2

A from-scratch redesign of GCSL, the scripting and configuration language
that pekit and Provium are written in. It is developed beside GCSL until it
can replace it, and is designed in small sessions interspersed with
implementation. The design is recorded on Acta task PEI-1807.

So far the language is a calculator: integers of any size, floats and
booleans, with arithmetic and comparisons.

```console
$ gcsl2 eval '2 ** 100 / 3'
4.2255020007607644e29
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
- `crates/gcsl2`: the stages run in order, for programs that embed GCSL.
- `crates/gcsl2-cli`: the `gcsl2` command.
- `docs/learn`: the Learn documentation, a Trail site of its own. It is not
  merged into the Peios Learn site yet.

## Use

```sh
cargo run -p gcsl2-cli -- eval '1 + 2 * 3'
cargo test
```

Snapshot tests use [insta](https://insta.rs); after an intended change to a
syntax tree or a diagnostic, review the new snapshots with `cargo insta
review`.
