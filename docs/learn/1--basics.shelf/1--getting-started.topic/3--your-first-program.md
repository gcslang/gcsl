---
title: Your first program
type: tutorial
description: Describe some backups, take out the repetition, see a mistake reported, and use the result.
---

In this tutorial you describe the folders on a computer that should be backed up, then print the commands that would do
it. You need the [`gcsl2` command](~gcsl/getting-started/install-it) and a text editor.

## Describe one backup

Make a file called `backups.gcsls` with this in it:

```gcsl title="backups.gcsls"
photos = {
    from = "/home/ada/Pictures"
    to = "/mnt/backup/pictures"
    keep = 30
}
```

Run it:

```console wrap
$ gcsl2 run backups.gcsls
{ photos = { from = "/home/ada/Pictures"; to = "/mnt/backup/pictures"; keep = 30 } }
```

`photos` is a **field**, and its value is an **object** with three fields of its own. You get back the whole file as one
object, on one line. The semicolons do the job that line breaks do in your file.

## Take out the repetition

A second backup would repeat most of that. Replace the file with this:

```gcsl title="backups.gcsls"
let home = "/home/ada"
let disk = "/mnt/backup"

let fn backup(folder: String, days = 7) {
    from = "{home}/{folder}"
    to = "{disk}/{folder.lower()}"
    keep = days
}

photos = backup("Pictures", days = 30)
music = backup("Music")
```

```console wrap
$ gcsl2 run backups.gcsls
{ photos = { from = "/home/ada/Pictures"; to = "/mnt/backup/pictures"; keep = 30 }; music = { from = "/home/ada/Music"; to = "/mnt/backup/music"; keep = 7 } }
```

There are three new things here:

- **`let` keeps something out of the result.** The file uses `home`, `disk` and `backup`, but they aren't fields.
- **Braces in a string hold code.** `"{home}/{folder}"` puts the two values in.
- **`fn` makes a function.** It gives an object, because its body has fields. `days` is 7 unless you say otherwise.

## Make a mistake

Misspell `days` in the second-last line:

```gcsl title="backups.gcsls" compile_fail
let home = "/home/ada"

let fn backup(folder: String, days = 7) {
    from = "{home}/{folder}"
    keep = days
}

photos = backup("Pictures", dyas = 30)
```

```text result
error: this function has no parameter `dyas`
  ╭▸ backups.gcsls:8:29
  │
8 │ photos = backup("Pictures", dyas = 30)
  │                             ━━━━
  │
  ╰ note: it is `(folder: String, days: Int = …): { from: String; keep: Int }`
help: a parameter with a similar name exists: `days`
  ╭╴
8 - photos = backup("Pictures", dyas = 30)
8 + photos = backup("Pictures", days = 30)
  ╰╴
```

The report shows where the mistake is, what the function takes, and what you probably meant. Nothing has run: GCSL
checks the whole file first. `gcsl2 check backups.gcsls` does only the checking.

You never said that `days` is a number. GCSL knows it from the 7.

## Do something with it

So far the program only describes. To act on the backups, put them in a list and go through it:

```gcsl title="backups.gcsls"
let home = "/home/ada"
let disk = "/mnt/backup"

let fn backup(folder: String, days = 7) {
    from = "{home}/{folder}"
    to = "{disk}/{folder.lower()}"
    keep = days
}

let backups = [
    backup("Pictures", days = 30),
    backup("Music"),
]

for backup in backups {
    print("rsync -a {backup.from}/ {backup.to}")
}
```

```console
$ gcsl2 run backups.gcsls
rsync -a /home/ada/Pictures/ /mnt/backup/pictures
rsync -a /home/ada/Music/ /mnt/backup/music
```

`print` writes a line. Items in a list have commas between them, and fields don't need any.

This time you don't get an object, because the file has no fields left. Everything in it is private or is there for what
it does.

## Where to go next

- [How GCSL thinks](~gcsl/getting-started/how-gcsl-thinks) has the few ideas that the rest of the language is built on.
- [Run a command](~gcsl/scripts/run-a-command) shows how to start `rsync` instead of printing it.
