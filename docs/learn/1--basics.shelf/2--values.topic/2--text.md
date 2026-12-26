---
title: Text
type: concept
description: Write strings, put values into them, spread them over several lines, and take them apart.
---

A **string** is text in double quotes. Single quotes aren't part of GCSL.

```gcsl
let folder = "Pictures"
let count = 3
"{count} copies of {folder.lower()}"
```

```gcsl result
"3 copies of pictures"
```

**Braces hold code.** Whatever is in them is worked out and put in the text. That works for strings, numbers and `true`
or `false`. For a list or an object you have to say how it should look, for example with
[`join`](#take-it-apart-and-put-it-together).

`+` joins two strings, but it won't turn a number into text. Use braces for that.

## Write awkward characters

| Written | Means |
| --- | --- |
| `\n`, `\t`, `\r` | A line break, a tab, a carriage return |
| `\"`, `\\` | A quote, a backslash |
| `{{`, `}}` | A brace |
| `\u{e9}` | The character with that number, here é |

A string with `r` in front is **raw**: backslashes and braces are ordinary characters in it. That suits Windows paths.

```gcsl
r"C:\new\{x}" == "C:\\new\\{{x}}"  # true
```

To write text with quotes in it, open and close the string with three. A single quote inside is then only text:

```gcsl
"""She said "hello"."""  # "She said \"hello\"."
```

## Write several lines

```gcsl
let folder = "Pictures"
let script = """
    cd /mnt/backup
    rsync -a /home/ada/{folder}/ .
    """
print(script)
```

```text result
cd /mnt/backup
rsync -a /home/ada/Pictures/ .
```

When the text starts on a line of its own, GCSL takes out the indentation that all the lines share, and the first and
last line breaks. So you can indent a long string like the code around it.

## Take a piece

```gcsl
"photos"[0]  # "p"
"photos"[-1]  # "s"
"photos"[0..3]  # "pho"
"photos"[3..]  # "tos"
```

Positions start at 0, and negative ones count from the end. A slice stops before its second number. Asking for a
position that isn't there is an error. `"photos".get(10)` gives `none` instead.

Characters are counted, not bytes, so `"héllo".len()` is 5.

## Look inside

```gcsl
"hot" in "photos"  # true
"photos.zip".endsWith(".zip")  # true
"photos.zip".indexOf(".")  # 6
```

Comparing two strings with `==` or `<` goes by the characters' numbers, so upper and lower case differ, and `"Z"` comes
before `"a"`. To ignore case, compare the `lower()` of both.

## Take it apart and put it together

```gcsl
"Pictures, Music".split(", ")  # ["Pictures", "Music"]
["Pictures", "Music"].join(" and ")  # "Pictures and Music"
"  a  few   words ".split()  # ["a", "few", "words"]
```

`split` with nothing in the parentheses splits at any run of spaces.

```gcsl
"  photos ".trim()  # "photos"
"holiday photos".replace(" ", "-")  # "holiday-photos"
"photos.zip".removeSuffix(".zip")  # "photos"
"7".padStart(3, fill = "0")  # "007"
```

Each of these gives a new string. The one that you started with doesn't change.

[The text methods](~gcsl/built-in-methods/text-and-bytes) has the full list. For patterns, see [regular
expressions](~gcsl/standard-modules/regular-expressions).
