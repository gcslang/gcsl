---
title: Checking Programs
type: how-to
description: Check a GCSL 2 module or script from the command line or see
  diagnostics as you edit with the language server.
related:
  - gcsl2/getting-started/running-programs
  - gcsl2/language/modules
---

Use `gcsl2 check` to find errors and warnings in a module or script before
you run it. An editor with language server support can show the same
diagnostics as you type, using your unsaved changes.

## Check a module or script

1. Build the command from a checkout of `gcsl2`.

   ```sh
   cargo build -p gcsl2-cli
   ```

2. Pass the module's directory to the command. You can also pass a `.gcsl`
   file in the module to check the whole module.

   ```sh
   target/debug/gcsl2 check path/to/module
   ```

   To check a script with its imports, pass its path. A `.gcsls` script
   stands alone even inside a module. A `.gcsl` file outside a module
   also stands alone.

   ```sh
   target/debug/gcsl2 check path/to/tool.gcsls
   ```

The command writes diagnostics to standard error. It exits with status 1
if there is an error or it can't check the path, and 0 otherwise. It
resolves imports from local files and stops after checking.

## Check as you edit

1. Set your editor's language server command for `.gcsl` and `.gcsls` files to
   `gcsl2 lsp`. Use the absolute path to your built `gcsl2` if the editor
   cannot find it in `PATH`. The server speaks the Language Server
   Protocol over standard input and output.

   In a Clackatoo language pack, set `server` and `roots` in
   `language.toml`.

   ```toml
   extensions = ["gcsl", "gcsls"]
   server = ["gcsl2", "lsp"]
   roots = ["mod.gcsl", "MOD.gcsl"]
   ```

2. Open a file in a module or a script. Fix an error or introduce one to
   see the diagnostics update. An unsaved edit can affect another file in the
   module, even one you haven't opened. A new file can belong to the
   module before you save it, even when its directories don't exist on
   disk yet. Closing it without saving removes it from the module.
   In Clackatoo, use `<Space>ds` to see the project's diagnostics.

3. Open the editor's file-symbol picker to jump to a function, binding,
   or type in the current file. The picker follows unsaved edits and can
   still show declarations while the file has errors. In Clackatoo, use
   `<Space>bs` or `:Symbols`. For deeply nested declarations, the
   language server limits the outline to 48 levels so editors can read
   it. Deeper declarations share the last level in source order.

4. When a diagnostic has a suggested edit, open the editor's code actions
   at the diagnostic to review and apply the quick fix. In Clackatoo,
   move the cursor to the diagnostic and press `gra`.

   For example, assigning to an ordinary binding declared without `mut`
   offers a fix to add it. Parameters and names from patterns cannot
   take `mut`, so they get no such suggestion. An unused name in an
   object pattern also gets no offer to prefix it with `_`, because
   that would read a different field.

   If a `??` default can never run, the checker warns and offers to
   remove it. When the edit would delete a comment, the warning stays
   and you can decide where to keep the comment before editing by hand.

   For `x+=1`, the editor offers `x += 1` to change `x` or `x+ = 1` to
   declare `x+`. After `let` or `mut`, or on a dotted declaration, only
   the declaration fits.

5. Use the editor's project symbol picker to find declarations by name
   across modules you have opened. Search includes unopened files in
   those modules and uses any unsaved edits. It also includes individual
   standalone files you have opened. A nested module joins the search
   when you open one of its own files.

   If you remove a workspace folder, any open buffers in it still get
   diagnostics and appear in search. When you close the last buffer for
   a program, the server stops following it unless it also belongs to
   another workspace folder.

   To use this search in Clackatoo, set `project_symbols_from_server = true`
   in the language pack. With a GCSL 2 editor focused, press `<Space>ps`,
   type part of a name, and press `Enter` on a result.

Editors that use language server folding and selection ranges can also
collapse multiline constructs and expand a selection from the cursor to
the surrounding expressions and statements.

## Inspect a name or expression

Hover shows the type or signature under the cursor and the documentation
written above its declaration. In Clackatoo, press `K` to open it.
For `fn tools.build`, hover over `build` to see the comment above the
function. Hover and signature help keep names such as `` `build id` ``
in backticks.
On an assignment target, hover shows the type the assignment gives the
binding.

Hover over a function to see any properties written on it, including
their arguments. In `#[timeout(30)]`, hover over `timeout` to see the
property declaration or use `gd` to open it.

In `test@boots(42)`, the two names have separate definitions. Hover
over `test` for the kind's signature and documentation or over `boots`
for the parameters, result and properties of that definition. Use `gd`
on either name to follow it, including through an import.

Signature help shows a callable's parameters while you write a call.
In Clackatoo, type `(` after the callable's name or type a comma between
arguments to open the signature. The editor highlights the parameter for
the current argument, including arguments given by name. It dismisses
the signature when you close the call.

- `gd` goes to a definition. For an imported name that can take you to
  another file. `gD` goes to the declaration, such as the import itself.
  In `import item as value from lib`, use `gd` on `item` or `value` to
  find the original definition, or on `lib` to open the directory's
  first file. The editor highlights `value` separately from `item`.
  In `util.Shape::Circle`, use `gd` on `Shape` for the enum or on
  `Circle` for its member.
  For a field in a plain object, `gd` goes to where it was written. If a
  value can come from several places, Clackatoo lists the possibilities.
- `gy` goes to the definition of a name's type. For an imported value,
  it follows any re-exports to find the type of the original binding.
- `gri` lists implementations of a trait, a trait method, or a declared type.
- Rest the cursor on a name in normal mode to highlight its occurrences
  in the file. Writes and declarations use a brighter highlight.
- Use `<Space>th` to toggle the hints that show inferred types inline.

Editors that support LSP semantic tokens can also color names by their
roles, such as type, parameter, function, and method.

## Find out why work is needed

If your editor lets you set language server initialization options, add
either or both of these settings to the `initialize` request. Both are
off by default.

```json
{
  "initializationOptions": {
    "evaluationHover": true,
    "evaluationHints": true
  }
}
```

With `evaluationHover`, hover over each `try` in this example.

```gcsl
fn check(n: Int): Bool {
    if n == 3 { throw "three" }
    n > 1
}

let xs = [1, 2, 3, 4]
whole = try xs.filter(check) catch []
first = try xs.filter(check).first() catch none
```

When you ask for `whole`, even for its first item, a later test could
fail. The first `try` has to check the filter to the end or until a test
fails. It reaches `3` and gives `[]`. The second `try` needs only the first
match. It gives `2` without testing `3`. See
[Failure and Laziness](~gcsl2/language/failure-and-laziness#a-try-finds-the-length-of-a-list-it-made).

With `evaluationHints`, turn on inlay hints in your editor to see short
labels next to the code. Look for `[guard]` on a
[standalone check](~gcsl2/language/assertions-and-guards#guards),
`[ordered]` on a call that runs in source order, and `[prefix]` on
`take`. A prefix limits the number of results you ask for. Finding that
many matches can still take a scan of the whole input.

The `[wait for branches]` hint on
[`parallel`](~gcsl2/language/functions#independent-work-with-parallel)
marks the point where the surrounding code waits for independent work.
The `[on exit]` hint on [`defer`](~gcsl2/language/functions#cleanup-with-defer)
marks cleanup that runs when the scope ends.

The server checks your unsaved code without running it. It can follow
list operations through direct calls and immutable local bindings in
the file. It can't predict which branches you'll take, what a host
will return, or the number of items you'll read.

### Request an explanation from an editor

The experimental `gcsl2/explainEvaluation` request works even when both
display options are off. Look for `experimental.gcsl2.explainEvaluation`
in the server capabilities. Send the same `textDocument` and `position`
as for hover, on a keyword or callee such as `try` or `first`.

The result gives the `range` of that token and a list of `steps`. Each
step gives a `range` in the same document, a `kind`, and a plain text
`detail`. Steps start at the cursor and follow the inputs. For the
second `try`, the kinds are `try`, `first`, then `fallibleFilter`.
The server returns `null` where it has no explanation.

## Complete code

Type part of a name to see matching names and keywords. When the cursor
is inside a name, accepting a suggestion replaces the whole name. An
existing `=` on a named argument or `=>` on a match arm stays in place.
In a `match` on an enum, completion lists unhandled members and adds
backticks where needed, as in `` Shape::`half circle` => ``.
If the enum is available through a directory, the suggestion includes
the path when needed, as in `api.Shape::Circle =>`. A local enum also
named `Shape` keeps its own list of members.

Editors that support snippets can insert a `parallel` block with a named
result or a `defer` statement with a cleanup call. The server offers
`defer` only where a statement can start.

After a dot, completion suggests fields and methods of the value on the
left. It can also offer named arguments and fields still needed in a
typed object.
After a type name and dot, it offers static members and methods that take
the value as their first argument. When a field hides a method of the same
name, the field's completion detail shows how to reach the method if the
checker knows a name for it.

In a type annotation, type `api.util.` to see the types shared by the
`util` directory that `api` exports. After `api.util.Shape::`, completion
lists the members of that directory's `Shape` enum.

Type `#[` for properties in scope or `#[lib.` for properties from an
imported directory named `lib`. Inside the parentheses, completion and
signature help work as they do in a function call.

Type `test@` to list definitions of the kind `test` in scope. For a dotted
name such as `test@dev.build`, you can keep typing through `test@dev.`
to narrow the list. If `test@dev` is itself a definition, type
`(test@dev).` or add a space after the dot to list its methods.

After `suite.test@`, completion lists the definitions of that kind held by
`suite`. A kind keyed on an enum has a separate list for each member,
such as `Toolchain::C@`. After a dot the kind must be a single name,
so completion writes the enum member in backticks, as in
`` suite.`Toolchain::C`@gcc ``. In an import, completion puts a dotted
definition's name in backticks so the import reads it as a single name,
as in `` import test@`dev.build` from lib ``.

When a parameter's type lists strings, completion offers them as you
write that argument, including inside the quotes. For example,
`mode: "debug" | "release" | String` suggests `"debug"` and `"release"`
while accepting any string. You can give the argument by position or
by name.

In Clackatoo, press `Ctrl+Space` in insert mode to ask for suggestions.
Selecting a template such as `match` inserts its skeleton. Use `Tab` to
move between the parts to fill in.
