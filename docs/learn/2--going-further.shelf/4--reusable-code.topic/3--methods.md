---
title: Methods
type: concept
description: Add functions that you call with a dot to your own types, and to the ones you didn't make.
---

An `impl` block gives a type **methods**, which are functions that you call on a value with a dot. Inside, `this` is
that value:

```gcsl
type Version = distinct { major: Int; minor: Int }

impl Version {
    fn text(): String { "{this.major}.{this.minor}" }
    fn next(): Version { Version{ major = this.major; minor = this.minor + 1 } }
}

let version = Version{ major = 1; minor = 4 }
[version.text(), version.next().text()]
```

```gcsl result
["1.4", "1.5"]
```

`impl` goes at the top level of a file, and not inside another block.

## Functions on the type itself

With `static`, a function belongs to the type and not to one of its values. The usual use is another way to make one:

```gcsl
type Version = distinct { major: Int; minor: Int }

impl Version {
    static fn parse(text: String): Version {
        let [major, minor] = text.split(".")
        Version{ major = Int.parse(major); minor = Int.parse(minor) }
    }
}

Version.parse("1.4")
```

```gcsl result
Version{ major = 1; minor = 4 }
```

## Add to a type that isn't yours

You can give methods to any type, even `Int`, or every object with certain fields:

```gcsl
impl Int { fn weeks(): Int { this * 7 } }
impl { from: String; days: Int } {
    fn label(): String { "{this.from} for {this.days} days" }
}

{ from = "Pictures"; days = 2.weeks() }.label()
```

```gcsl result
"Pictures for 14 days"
```

In a project, such a method works in the folder where you wrote it, in the folders inside that, and in files that import
it. So it can't get in anybody else's way. A method in the same folder as its type works everywhere.

If two could apply, the one for the narrower type wins.

## If a field has the same name

The field comes first. To get the method, call it on the type, with the value in the parentheses:

```gcsl
let days = { keys = 3; photos = 30 }

[days.keys, Object.keys(days)]
```

```gcsl result
[3, ["keys", "photos"]]
```

`Object` is the type of every object. This works for any method of any type, as in `String.upper("abc")`.

## Methods and functions in an object

You can also write a `fn` in an object. It's then one of that object's fields, and can use the others:

```gcsl
let photos = {
    size = 120
    copies = 2
    fn total() { size * copies }
}
let safer = { ...photos; copies = 3 }

[photos.total(), safer.total()]
```

```gcsl result
[240, 360]
```

The copy's function uses the copy's fields. Use this for a single object and its variations, and an `impl` for a type
that has many values.
