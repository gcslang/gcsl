---
title: Setting Up Editor Highlighting
type: how-to
description: Build the Tree-sitter grammar for GCSL 2 and use it to color
  modules and scripts in Clackatoo.
related:
  - gcsl2/getting-started/laying-out-a-project
  - gcsl2/language/strings
---

Use the GCSL 2 Tree-sitter grammar to color `.gcsl` and `.gcsls` files
as you type. The editor reads comments, names, literals, and delimiters
from the grammar. It recognizes declaration words such as `extern`,
`default impl`, `defkind`, and `property` where they introduce a
declaration. The language server supplies the diagnostic messages and
can color names by their role in the program.

## Before you start

- A checkout of `gcsl2`.
- Tree-sitter CLI 0.27.1 and a C compiler for the native tests.
- A WASI SDK and Binaryen for the WebAssembly build.
- Clackatoo, or another editor that loads Tree-sitter grammars.

## Build and install the grammar

1. From the repository, run Tree-sitter's tests and build the WebAssembly
   parser.

   ```sh
   cd editors/tree-sitter-gcsl2
   tree-sitter test
   tree-sitter build --wasm --output grammar.wasm .
   ```

   If the CLI cannot find your toolchains, set `TREE_SITTER_WASI_SDK_PATH`
   and `TREE_SITTER_BINARYEN_PATH` to their installation directories.
   After editing `grammar.js`, regenerate the parser with
   `tree-sitter generate --abi 15` before running the tests.

2. For Clackatoo, create a `gcsl2` pack in
   `~/.local/share/clackatoo/languages/`. Copy `grammar.wasm`,
   `queries/highlights.scm`, and `queries/indents.scm` into the pack.
   Set these fields in the pack's `language.toml`.

   ```toml
   grammar = "gcsl2"
   extensions = ["gcsl", "gcsls"]
   roots = ["mod.gcsl", "MOD.gcsl"]
   ```

   Keep your language server command in `server` if you use one. Clackatoo
   chooses the first matching pack, so give each extension one owner.

3. Open a GCSL 2 file. If you replaced a loaded grammar, restart Clackatoo's
   daemon when convenient so it reads the new pack.

## Check the result

Open a script with an interpolated string such as `"total: {4 * 2}"`.
The string, braces, and expression should have separate colors according
to your theme. In a raw string such as `r"{4 * 2}"`, the braces and their
contents use the string color.
