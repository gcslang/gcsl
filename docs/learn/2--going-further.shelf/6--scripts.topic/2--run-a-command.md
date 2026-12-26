---
title: Run a command
type: how-to
description: Start another program, use what it prints, and handle it going wrong.
---

Import `exec` from `"process"`, and give it a list: the program, then each argument.

```gcsl
import exec from "process"

let folder = "My pictures"
exec(["mkdir", "-p", folder])
exec(["echo", "Made", folder])
{}
```

```text result
Made My pictures
```

Each item reaches the program exactly as it is, so spaces, quotes and `$` in a name can't cause trouble.

> [!NOTE] Why the `{}`?
> A script prints its last value, and `exec` gives an object with the details. `{}` is an empty object, which isn't
> printed.

A `cmd` string saves some typing. It's split at the spaces, and a value that you put in stays in one piece:

```gcsl
let folder = "My pictures"
let extra = ["--verbose", "--checksum"]

cmd"rsync -a {extra} {folder} /mnt/backup"
```

```gcsl result
["rsync", "-a", "--verbose", "--checksum", "My pictures", "/mnt/backup"]
```

It gives a list, so you use it as `exec(cmd"…")`. A list that you put in adds each of its items.

## Use what it prints

You see the output as it arrives, and it's in the result as well. Use `output = "capture"` to keep it off the screen:

```gcsl
import exec from "process"

let found = exec(["uname", "-s"], output = "capture")

[found.status, found.stdout.trim()]
```

```gcsl result
[0, "Linux"]
```

`output = "show"` does the opposite, which is right for a command that prints a great deal.

## When it fails

A command that ends with a status other than 0 throws an error, so a script stops there unless you [catch
it](~gcsl/errors/throw-and-catch):

```gcsl
import exec from "process"
import "fs"

try {
    exec(["sh", "-c", "echo 'disk full' >&2; exit 3"], output = "capture").stdout
} catch err {
    Error::ExecFailed => "status {err.status}: {err.stderr.trim()}"
    Error::CommandNotFound => "{err.command[0]} isn't installed"
    else => throw err
}
```

```gcsl result
"status 3: disk full"
```

These errors belong to `"fs"`, so import that module, or something from it, to catch them by name.

If a failure is an ordinary answer, as with `grep` or `diff`, turn the check off and look at the status:

```gcsl
import exec from "process"

let same = exec(["test", "1", "=", "2"], check = false).status == 0
same
```

```gcsl result
false
```

## Give up after a while

```gcsl
import exec from "process"
import "fs"
import Duration from "time"

try exec(["sleep", "60"], timeout = Duration.seconds(0.1)).status catch err {
    Error::Timeout => "it took too long"
    else => throw err
}
```

```gcsl result
"it took too long"
```

## Use the shell

For a pipe, a wildcard or anything else that a shell does, use `shell`. It runs its text with `/bin/sh`:

```gcsl
import shell from "process"

shell("printf 'b\\na\\n' | sort", output = "capture").stdout.lines()
```

```gcsl result
["a", "b"]
```

> [!CAUTION]
> The shell reads all of the text as code, including whatever you put into it. Don't build it from names or input that
> you don't control. `exec` doesn't have this problem.

## All the options

`exec` and `shell` take the same ones:

| Option | What it does |
| --- | --- |
| `output` | `"both"`, `"capture"` or `"show"` |
| `check` | `false` to get a failed result back, and not an error |
| `timeout` | A `Duration` after which the command is stopped |
| `stdin` | Text for the command to read, or `io.stdin` to pass yours on. It gets no input otherwise |
| `env` | Environment variables to add or change, as in `{ LC_ALL = "C" }` |
| `inheritEnv` | `false` to start with no variables but those |
| `stdout`, `stderr` | A [writer](~gcsl/standard-modules/paths-and-streams) that receives the output instead |

The result has `status`, `stdout`, `stderr` and `dir`, the folder it ran in. Its type is `ExecResult`, which you can
import from `"process"`.

- **In another folder:** `Dir("Pictures").exec(["ls"])`, with `Dir` from `"fs"`.
- **A program in a file:** `File("tools/copy.sh").run(["--now"])`, with `File` from `"fs"`.
- **To see whether a program is installed:** `find("rsync")` from `"process"` gives its file, or `none`.
