---
title: Cleanup and parallel work
type: concept
description: Make sure that something happens on the way out, and say which steps don't have to wait for each other.
---

## Clean up afterwards

`defer` puts something off until the end of the block it's in:

```gcsl
fn copy(folder: String) -> {
    print("Mounting the disk")
    defer print("Unmounting the disk")

    print("Copying {folder}")
}

copy("Pictures")
```

```text result
Mounting the disk
Copying Pictures
Unmounting the disk
```

So the two halves of a job can be written side by side. It runs however the block ends, including when it fails:

```gcsl
fn copy(folder: String) -> {
    defer print("Unmounting the disk")
    if folder == "" { throw "no folder" }
    print("Copying {folder}")
}

try copy("") catch err { else => print("Stopped: {err.message()}") }
```

```text result
Unmounting the disk
Stopped: no folder
```

- With more than one, the last runs first, so things are undone in the opposite order.
- Only a `defer` that was reached counts. If mounting fails, nothing is unmounted.
- Inside a loop, it runs at the end of each time round.

## Say what can overlap

Ordered calls wait for each other. In a `parallel` block, they don't have to:

```gcsl
fn size(folder: String) -> { print("Measuring {folder}"); folder.len() }

let sizes = parallel {
    photos = size("Pictures")
    music = size("Music")
}
"{sizes.photos} and {sizes.music}"
```

```text result
Measuring Pictures
Measuring Music
"8 and 5"
```

Each line is a **branch**. It's either a name and a value, which you find in the result under that name, or a call that
is only there for what it does. The code after the block waits for all of them.

Branches can't use each other's results, or change names outside the block. If one fails, the others are cancelled,
their `defer`s run, and the block fails.

> [!IMPORTANT] It allows overlapping, and doesn't promise it
> Whether two branches really run at once is up to the program that runs your code. `gcsl2 run` does one after the
> other: two commands of a second each take two seconds. Another program that [embeds
> GCSL](~gcsl/embedding/answer-later) can have several under way at once.
