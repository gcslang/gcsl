---
title: Objects
type: concept
description: How GCSL 2's blocks and files give objects, how a block's names
  differ from its fields, how spreads copy and replace fields, and why the
  empty object stands for no value.
related:
  - gcsl2/language/functions
  - gcsl2/language/bindings
  - gcsl2/language/when-values-are-computed
  - gcsl2/language/statements-and-lines
---

An object is a set of named fields. In GCSL 2, objects aren't built by a
special syntax: every block is a way to make one. A file is a block too, so
a configuration file, a module, an object, and the result of a block are all
the same thing.

## Blocks give objects

A block is a sequence of statements, in braces or making up a file. If it
declares any field, its value is an object of its fields:

```gcsl
window = {
    width = 1920
    height = 1080
    let border = 4
    inner-width = width - border * 2
}
```

`window` is `{ width = 1920; height = 1080; inner-width = 1912 }`. `border`
is a local, so it isn't part of the object.

A block that declares no fields gives the value of its last expression:

```gcsl
let area = {
    let width = 3
    let height = 4
    width * height
}
```

`area` is `12`.

A block that declares no fields and doesn't end in an expression gives the
empty object, `{}`. It's what GCSL 2 has where other languages have a value
meaning "nothing": an object with no fields carries no information. A value
that might be missing is a different thing, written `none`; see
[Types](~gcsl2/language/types).

A block that declares fields can't end in an expression as well: its value
is its object, so the expression would never be used, and that is an
error.

Read a field with `.`: `window.width`. `"width" in window` tells whether
an object has a field, and `for key, value in window` goes through its
fields in order; see [Loops](~gcsl2/language/loops). A `let` can take an
object's fields as locals; see [Bindings](~gcsl2/language/bindings).

## Names and fields

Each block keeps two lists: its **names**, which its code can refer to, and
its **fields**, which its object holds. Each kind of statement adds to one
or both:

| Statement | Adds a name | Adds a field |
|---|---|---|
| `let x = 1` | Yes | No |
| `x = 1` | Yes | Yes |
| `...other` | No | Yes, every field of `other` |

So the fields a block declares are also names in it, as `width` is in
`inner-width = width - border * 2` above.

## Spreads

`...other` copies every field of the object `other` into the block's
object:

```gcsl
let base = { width = 100; height = 50 }
wide = { ...base; width = 300 }
```

`wide` is `{ width = 300; height = 50 }`. A field declared after a spread
replaces the spread's field of the same name. A later spread also replaces
the fields of an earlier one.

A replacement must fit the type of the field it replaces, with literal
types widened, and the new object's field has the new value's type:

```gcsl
base = { mode = "debug"; jobs = 1 }
release = { ...base; mode = "release" }
```

`mode = "release"` can replace `mode = "debug"`, because both are strings.
`mode = 3` can't, and is an error, so code that reads `mode` from objects
made this way can rely on it being a string.

An integer given for a `Float` field becomes a float. The same rule
applies when you write the key in brackets. If you also write a type
for the replacement, that type must fit the inherited field. For a
`Float` field, `scale = 3` and `scale: Float = 3` both give `3.0`.
Writing `scale: Int = 3` would promise an integer instead.

A spread never adds names. In the example, the block can't refer to
`height` by name, because nothing in it declares `height`. Read it from the
spread object instead: `base.height`. What a name refers to therefore never
depends on which fields an object happens to have, so adding a field to
`base` can't change what any name means where it's spread.

A spread does replace the value of a field declared above it, and the name
follows, so code after the spread sees the new value. This makes a common
pattern work: defaults, then overrides, then values derived from both.

```gcsl
let overrides = { version = 2 }
package = {
    version = 1
    ...overrides
    revision = version * 100    # 200
}
```

A spread changes only fields. A local with the same name as one of the
spread's fields keeps its own value, and the checker warns when a name
could be mistaken for a spread's field it isn't.

A spread also copies the definitions of other kinds an object holds,
such as tests, which are not its fields: see
[Kinds](~gcsl2/language/kinds#definitions-held-by-an-object).

### Spreading a list, or `none`

A spread of a list of objects copies the fields of each object in turn,
so a later object's field replaces an earlier one's. This makes a field
for each item of a loop:

```gcsl
let names = ["zlib", "curl"]
libraries = {
    ...for name in names { { $name = "lib{name}.so" } }
}
```

`libraries` is `{ zlib = "libzlib.so"; curl = "libcurl.so" }`.

A spread of `none` adds nothing. An `if` without an `else` gives `none`
when its condition doesn't hold, so a spread of one adds fields only when
it does:

```gcsl
package = {
    name = "curl"
    ...if debug { { strip = false } }
}
```

Which fields such a spread adds isn't known until the program runs, so a
field it might add is read as possibly `none`: `package.strip` is a
`Bool | None`. For the same reason, a field declared above it that it
could replace is an error, as it is for any spread whose fields aren't
known; declare the field after the spread instead. Like any spread, it
adds fields and never names.

The list's items are computed, to find their fields, but the fields'
values are computed only when something needs them.

## Functions in an object

A [function](~gcsl2/language/functions) defined in a block that declares
fields is a field of the block's object. It reads the block's fields
through the object it is called on, so a copy made with a spread uses its
own fields:

```gcsl
shape = {
    width = 3
    height = 4
    fn area() { width * height }
}
wide = { ...shape; width = 10 }
areas = [shape.area(), wide.area()]    # [12, 40]
```

`this` names the object the function was called on: `this.width` is the
same as `width` there. A lambda inside the function doesn't change what
`this` is. `this` can only be used in a function in an object, or in a
method in an [`impl` block](~gcsl2/language/traits-and-methods).

If a local binding hides a field, the bare name reads the local binding.
Use `this` to read the field. In a copy, the local binding keeps its
original value even when the field changes.

```gcsl
let build = {
    jobs = 4
    let jobs = 1
    fn limits() { [this.jobs, jobs] }
}
let large = { ...build; jobs = 8 }
[build.limits(), large.limits()]    # [[4, 1], [8, 1]]
```

Because a copy can replace a field, a function in an object sees the
block's fields at their widened types: in `shape`, `width` is an `Int`,
not `3`. A field computed from others, such as `perimeter = 2 * (width +
height)`, is computed once, when the object is made, and keeps its value
in a copy. A function computes its result each time it is called.

If a function reads a mutable field, the field's final value must still
fit the type the function saw. For example, after `mut width = 3` and
`fn double() { width * 2 }`, the block can finish with `width := 4`.
It can't finish with `width := "wide"`, because a call to `double` on
the finished object would read a string.

This also matters when a spread copies a function. While that function
remains in the object, GCSL checks that the final values of the mutable
fields it could read still fit their inherited types. A temporary change
is fine if the field has a suitable value again when the block ends.

A function in an object read without being called stays bound to the
object it was read from:

```gcsl
let area-of-wide = wide.area
area-of-wide()    # 40
```

Called by name inside its own block, before the block has made its object,
a function in an object reads the fields declared above it, with their
values there.

Only a spread rebinds a function. A function is bound to the block it's
declared in. A field of that block that names it, as `g = boots` does,
is one of the block's functions too. A spread copies the object, and the
copy's functions read the copy's fields. Put as a value in another
object or in a list, a function still reads its own block's fields.

```gcsl
let b = {
    size = 1
    fn boots(): Int { size }
    g = boots
    o = { size = 9; h = boots }
}
copy = { ...b; size = 5 }
sizes = [copy.boots(), copy.g(), b.o.h()]    # [5, 5, 1]
```

A function read through an import keeps its own directory's fields.

An object given a type with fewer fields keeps the functions the type
lists, and they still read the fields they need from the object they came
from.

## Methods and fields

A type can have [methods](~gcsl2/language/traits-and-methods), which an
`impl` block gives it. After a dot, a field that the object's type names
wins over a method of the same name. So `object.name` reads the field if
the object's type lists it, and finds the method otherwise. A method
added to every object never takes a field away:

```gcsl
impl { [Any]: Any } { fn describe(): String { "an object" } }

let package = { name = "zlib"; describe = "a compression library" }
[package.describe, { name = "curl" }.describe()]    # ["a compression library", "an object"]
```

A method that a field hides is reached through its type, with the value
first. `Object` is the prelude's name for `{ [Any]: Any }`, the type of
every object:

```gcsl
impl { [Any]: Any } { fn describe(): String { "an object" } }

let package = { describe = "a compression library" }
Object.describe(package)    # "an object"
```

See [calling a method through its
type](~gcsl2/language/traits-and-methods#calling-a-method-through-its-type).
`object["name"]` and `object.$name` always read the field.

A function in an object is a field like any other, so it wins over a
method of the same name too, and `object.name()` calls it.

Calling a field that isn't a function, where a method of the same name
exists, is reported with the way to reach the method:

```text
error: `describe` here is a field, a `String`, which cannot be called
  ╭▸ input.gcsl:4:9
  │
4 │ package.describe()
  │ ┬────── ━━━━━━━━
  │ │
  │ this has the field `describe`
  │
  ├ note: after a dot, a field wins over a method of the same name
  ╰ help: to call the method, write `Object.describe(package)`
```

A type for other fields, as in `{ [String]: Int }`, names no field, so
after a dot a method wins over an entry of the same name. Read the entry
with `[…]`. When an object can be one of several types, and some of them
name the field while others have the method, `.` is an error: narrow the
value first, with `is` or `match`.

## Keys

Each field has a key. A field declared with a name, such as `width`, has
that name, as a string, for its key. Any other value that can be compared
can be a key too, written in brackets:

```gcsl
let ports = { [80] = "http"; [443] = "https"; ["80"] = "text" }
[ports[80], ports["80"], 443 in ports]    # ["http", "text", true]
```

`80` and `"80"` are different keys, as they are different values. A float
that is an integer is the same key as that integer, as `1.0 == 1`. Numbers,
strings, booleans, `none`, and lists and objects of them can be keys.
Ranges, callables, and types can't, and a key declared twice in one block
is an error.

A string key is a name: `["two words"] = 1` declares the same field as
`` `two words` = 1 ``, and the object shows it as a name.

Two keys are the same when `==` says they are. A type that says what it
is compared by, with an `impl` of `Equatable`, says so for keys too, at
any depth in the key:

```gcsl
type Name = distinct String
impl Equatable for Name { fn equalBy(): Any { this.lower() } }

let owners = { [Name{ "Zlib" }] = "madler" }
[Name{ "zlib" } in owners, owners[Name{ "ZLIB" }]]    # [true, "madler"]
```

When a later field replaces an earlier one with an equal key, as a spread
does, its key replaces the earlier key too, in the earlier field's place.

### Reading a field by its key

`object[key]` reads the field whose key is `key`, and `object.$name` reads
the field named by the string `name`. In a block, `$name = value` declares
a field named by a string, and `$(…)` computes the name from any
expression:

```gcsl
let setting = "jobs"
let config = { $setting = 4; $("max-" + setting) = 8 }
[config, config.$setting, config["max-jobs"]]    # [{ jobs = 4; max-jobs = 8 }, 4, 8]
```

A key known before the program runs, such as a literal or a binding that
always holds one value, reads that field. Reading a field the object
doesn't have is an error, as `.` is.

A key known only while the program runs might not be one of the object's.
Reading with it gives the field's value, and throws
`Error::KeyNotFound` if the object has no such field, as `xs[i]` throws
for a list:

```gcsl
let config = { jobs = 4 }
let setting: String = "threads"
try config[setting] catch 1    # 1
```

`config.get(setting)` gives `none` instead, and `config.has(setting)`
asks whether the field is there, as `setting in config` does:

```gcsl
let config = { jobs = 4 }
let setting: String = "threads"
[config.get(setting) ?? 1, config.has(setting)]    # [1, false]
```

An object type can give a type to fields beyond those it lists, which
lets an object hold fields whose keys are worked out while the program
runs. See [Types](~gcsl2/language/types#object-types).

## The methods of every object

An object isn't iterable, but every object has methods that ask about its
fields and make new objects from them. Each gives a new value; the object
it is called on never changes.

| Method | Gives |
|---|---|
| `len()` | The number of fields. |
| `isEmpty()` | Whether it has none. |
| `keys()` | The keys, in the order of the fields. |
| `values()` | The values, in the same order. None is computed. |
| `entries()` | Each key with its value, as `[key, value]`. |
| `has(key)` | Whether it has a field with the key, as `key in object` asks. |
| `get(key)` | The field's value, or `none` if it has no such field. |
| `each(body)` | Runs `body` with each key and value, in order. It can be ordered. |
| `filter(test)` | The fields `test` gives `true` for, given each key and value. |
| `pick(...keys)` | Only the fields with those keys. A key it doesn't have is skipped. |
| `omit(...keys)` | Every field but those. |
| `mapValues(f)` | The same keys, each holding `f` of its value, computed when it's needed. |
| `mapKeys(f)` | The same values, each under `f` of its key. Two keys that give one throw `Error::DuplicateKey`. |
| `merge(other)` | `{ ...object; ...other }`: `other`'s fields replace. |
| `mergeDeep(other)` | As `merge`, but where both hold an object under one key, those are merged in turn. |

```gcsl
let package = { name = "zlib"; version = "1.3"; jobs = 4 }
[package.keys(), package.pick("name", "version"), package.omit("jobs")]
# [["name", "version", "jobs"], { name = "zlib"; version = "1.3" }, { name = "zlib"; version = "1.3" }]
```

```gcsl
let defaults = { build = { jobs = 1; cc = "gcc" }; name = "x" }
defaults.mergeDeep({ build = { jobs = 4 } })
# { build = { jobs = 4; cc = "gcc" }; name = "x" }
```

The [replacement rule](~gcsl2/language/objects#spreads) applies at
each level. Here `jobs` can change from `1` to `4` because both are
integers. It can't change to a string. If `build` can have several
shapes, the replacement must fit each shape that already has `jobs`.

A field that a method hides is reached through `Object`: a configuration
with a field called `keys` still reads it with a dot, and
`Object.keys(config)` calls the method.

### The types of what they give

Each method's result has a type worked out from the type of the object it
is called on, so nothing is lost to `Any`. The keys of `{ name: String;
jobs: Int }` are a `List<"name" | "jobs">`, its entries a `List<["name",
String] | ["jobs", Int]>`, and `pick("name")` gives a `{ name: String }`.
A field that a method might leave out, as `filter` can leave out any field,
is [optional](~gcsl2/language/types#optional-fields) in the result:

```gcsl
let package = { name = "zlib"; jobs = 4 }
let busy = package.filter((key, _value) => key == "jobs")
busy.jobs ?? 1    # 4
```

`merge` is typed as the spread it is, with a spread's check: a field it
replaces must be replaced by a value of the field's type, with literal
types widened.

`mapValues` checks its function once, with the type of every value, so
on `{ a: Int; b: String }` it is given an `Int | String`.

An unordered `mapValues` computes each field when you read it. If you
give `mapValues`, `mapKeys`, or `filter` an ordered callback, the method
runs it for the visible fields in declaration order, even if you never
read the result. See
[How much is computed](~gcsl2/language/iterable-methods#how-much-is-computed).

### What they see

A value can hold fields its type doesn't list: one narrowed from `Any`,
or given to a type parameter. Every method but `merge` and `mergeDeep`
sees the fields the type lists, as a `for` loop over the object does, so
what it gives always fits its type. `merge` and `mergeDeep` are spreads,
which copy every field.

### Making an object from a list

Three methods of every iterable make an object:

| Method | Gives |
|---|---|
| `group(by)` | Each key `by` gives, with the list of items that give it. The groups keep the order their first items came in. |
| `keyed(by)` | Each key `by` gives, with its item. Two items that give one key throw `Error::DuplicateKey`. |
| `toObject()` | An object of the items, which are `[key, value]` pairs. A key twice throws `Error::DuplicateKey`. |

```gcsl
let packages = [{ name = "zlib"; kind = "lib" }, { name = "curl"; kind = "bin" }, { name = "pcre"; kind = "lib" }]
let byKind = packages.group(p => p.kind)
[(byKind.lib ?? []).len(), packages.keyed(p => p.name).curl?.kind]    # [2, "bin"]
```

No group need be there, even one whose key the type names, so each is
optional: `byKind.lib` is a list or `none`.

## Objects are values

An object never changes once its block has finished, and it has no
identity of its own: it is nothing but its fields. A copy made by a spread
shares the original's fields, so a field computed for one is computed for
both.

`==` compares two objects by their fields: they are equal if they have the
same keys, and the values for each key are equal. The order of the fields
doesn't matter:

```gcsl
[{ a = 1; b = 2 } == { b = 2; a = 1 }, { a = 1 } == { a = 1.0 }, { a = 1 } == { b = 1 }]    # [true, true, false]
```

Comparing two objects whose fields can never be equal, such as `{ a = 1 }`
and `{ a = "x" }`, is an error, as comparing an `Int` with a `String` is.
