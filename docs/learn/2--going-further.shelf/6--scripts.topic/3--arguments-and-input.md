---
title: Arguments and input
type: how-to
description: Take arguments, read what somebody types or pipes in, and end with a status.
---

Whatever comes after the file's name goes to your script. `args` in `"env"` gives it as a list of strings:

```gcsl title="backup.gcsls"
import args from "env"

let folder = args()[0]
let days = Int.parse(args().get(1) ?? "30")

"{folder}, every {days} days"
```

```console
$ gcsl2 run backup.gcsls Pictures
"Pictures, every 30 days"
$ gcsl2 run backup.gcsls Pictures 7
"Pictures, every 7 days"
```

`get(1)` gives `none` if there's no such argument, and `??` replaces that.

Put `--` first if an argument could be taken for one of `gcsl2`'s own options, as in `gcsl2 run backup.gcsls --
--color`.

## Environment variables

```gcsl
import "env"

env.get("BACKUP_DISK") ?? "/mnt/backup"
```

```gcsl result
"/mnt/backup"
```

`get` gives a string, or `none` if the variable isn't set. `env.all()` gives every variable as an object.

## Ask a question

```gcsl title="ask.gcsls"
import "io"

io.stdout.write("Which folder? ")
let folder = io.stdin.readLine() ?? "Pictures"

print("Copying {folder}")
```

```console
$ echo Music | gcsl2 run ask.gcsls
Which folder? Copying Music
```

`print` always ends the line, and `write` doesn't. `readLine` gives `none` when there's nothing more to read.

## Read what's piped in

`io.stdin.lines()` gives the input a line at a time, so it can be as long as you like:

```gcsl title="photos.gcsls"
import "io"

for line in io.stdin.lines() {
    if line.endsWith(".jpg") { print("photo: {line}") }
}
```

```console
$ printf 'beach.jpg\nnotes.txt\nsnow.jpg\n' | gcsl2 run photos.gcsls
photo: beach.jpg
photo: snow.jpg
```

`io.stdin.read()` gives all of it as one string.

## Print problems separately

Results go to standard output, so that they can be piped on. Send anything else to standard error, with `eprint`:

```gcsl
eprint("Skipping notes.txt")
```

```text result
Skipping notes.txt
```

## End with a status

A script that gets to its end has status 0, and one stopped by an error has status 1. To choose another, use `exit`:

```gcsl title="check.gcsls"
import args from "env"
import exit from "process"

if args().len() == 0 {
    print("Usage: check.gcsls FOLDER")
    exit(2)
}

print("Checking {args()[0]}")
```

```console
$ gcsl2 run check.gcsls; echo "status $?"
Usage: check.gcsls FOLDER
status 2
```

`exit` ends the script at once, but [`defer`](~gcsl/when-code-runs/cleanup-and-parallel-work) still cleans up.

If the script can't go on because of what it was given, `abort "there's no disk"` is simpler: it prints the message and
ends with status 1.
