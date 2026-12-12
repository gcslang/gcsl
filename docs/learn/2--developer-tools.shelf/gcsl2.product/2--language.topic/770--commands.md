---
title: Running Commands
type: concept
description: How to pass arguments, run a command in a directory, redirect
  output, and handle failures.
related:
  - gcsl2/language/files
  - gcsl2/language/streams
  - gcsl2/language/environment
---

Import `"process"` to run commands. `exec` takes the program name followed
by its arguments as a list. Spaces inside one argument stay there. Dollar
signs and wildcards are ordinary characters.

```gcsl
import "process"

let result = process.exec(["printf", "%s", "two words"], output = "capture")
assert result.status == 0
assert result.stdout == "two words"
```

A name without a slash uses the search path. `process.find(name)` returns
the matching file or `none`. To use shell syntax, pass a script to
`process.shell`, which invokes `/bin/sh -c`.

The result holds `status`, `stdout`, `stderr`, and `dir`. Call
`dir.exec(command)` or `dir.shell(script)` on a directory to run there.
Use the result's `dir` to read files the command produced. To run a
particular file, call its `run` method. The parameter named `` `in` ``
uses backticks because `in` is a keyword.

```gcsl
import File, Dir from "fs"

let tool = File("/bin/echo")
let result = tool.run(cmd"hello", `in` = Dir.current(), output = "capture")
assert result.stdout == "hello\n"
```

## Input and output

By default the command inherits the environment. Pass `env = { LANG = "C" }`
to add or change variables for the command or `inheritEnv = false` to
start with an empty environment. `stdin` accepts a string or an
`io.Reader`. The default supplies no input.

| `output` | Show the output as it arrives | Keep the text in the result |
| --- | --- | --- |
| `"both"` (default) | Yes | Yes |
| `"capture"` | No | Yes |
| `"show"` | Yes | No |

Pass a writer as `stdout` or `stderr` to redirect that stream.
The command writes chunks to that writer and leaves the corresponding
result field empty. The other stream still follows `output`.

## Failures

Import `"fs"` to name the errors that `Dir.exec` declares. An unknown
program throws `Error::CommandNotFound`. A nonzero exit throws
`Error::ExecFailed` with the command, status, and any captured output.
Pass `check = false` to inspect the result yourself instead.

The optional `timeout` takes a `Duration` from `"time"`. If the deadline
expires, the host stops the command and throws `Error::Timeout`.

## End a script

`process.exit(status)` ends the script, even inside a `try`. The default
status is zero. The command returns the low eight bits of the status
without printing a result. For example, `process.exit(-1)` returns 255.

With `Bindings::system`, the embedding process stays alive. The request
ends with a failure whose `exit_status()` gives the requested status.
Other failures give `None`.
