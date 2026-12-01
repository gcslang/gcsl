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
an object has a field, and `for name, value in window` goes through its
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
`this` is. `this` can only be used in a function in an object.

Because a copy can replace a field, a function in an object sees the
block's fields at their widened types: in `shape`, `width` is an `Int`,
not `3`. A field computed from others, such as `perimeter = 2 * (width +
height)`, is computed once, when the object is made, and keeps its value
in a copy. A function computes its result each time it is called.

A function in an object read without being called stays bound to the
object it was read from:

```gcsl
let area-of-wide = wide.area
area-of-wide()    # 40
```

Called by name inside its own block, before the block has made its object,
a function in an object reads the fields declared above it, with their
values there.

An object given a type with fewer fields keeps the functions the type
lists, and they still read the fields they need from the object they came
from.

## Objects are values

An object never changes once its block has finished, and it has no
identity of its own: it is nothing but its fields. A copy made by a spread
shares the original's fields, so a field computed for one is computed for
both. Comparing objects isn't supported yet.
