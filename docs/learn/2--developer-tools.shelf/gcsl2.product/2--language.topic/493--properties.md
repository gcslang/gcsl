---
title: Properties
type: concept
description: How a GCSL 2 property, declared with property, attaches
  constant metadata to a declaration with #[name(…)], for kinds, tools and
  hosts to read without running the program.
related:
  - gcsl2/language/kinds
  - gcsl2/language/functions
---

A property attaches metadata to a declaration: a timeout for a test, a
tag, a target architecture. It is declared once, then put on as many
declarations as need it:

```gcsl
property timeout(seconds: Int)
property repeated tag(name: String)

#[timeout(30)] #[tag("vm")] #[tag("slow")]
test boots() { vm.boot() }
```

A property doesn't change what a declaration does. It is read by tools
and hosts, and by the kind a definition is written with, without running
the program.

## Declaring a property

Declare a property with `property`, its name and its parameters. Each
parameter needs its own name, which becomes a field of the object the
property holds. A parameter can have a default. A property can't have
type parameters.

```gcsl
property timeout(seconds: Int)
property retries(count: Int = 3)
property slow()
```

A property is a name like any other. It is imported and exported as any
name is, a directory's object holds it as a field, and `let property`
makes it private to its block or file.

A property declared `repeated` can be put on one declaration more than
once. Any other can be put on a declaration only once.

## Putting a property on a declaration

`#[name(arguments)]`, written before a declaration, puts the property on
it. The arguments are checked against the property's parameters as a
call's arguments are: by position or by name, with defaults for those
left out. So a misspelt name or a wrong type is an ordinary error.

```gcsl
#[timeout(seconds = 30)] #[retries] fn deploy() -> { … }
#[slow] test everything() { … }
```

You can leave out the parentheses, as in `#[retries]` and `#[slow]`, when
the property needs no arguments. A rest parameter receives an empty
list if you give it no arguments.

A property read from a directory an import bound is written with the
directory's name: `#[jig.timeout(30)]` after `import jig`.

A property can be put on any declaration: a definition of any kind, a
binding or a field, a type or an enum's member, an `impl` and its
methods, a trait's members, and another property. It can't be put on a
statement, an import or a parameter.

## Arguments are constants

A property's arguments, and its parameters' defaults, are constants, so
that what a declaration has put on it is known without running the
program. A constant is:

- a literal, other than an interpolated string, or `-` before a number;
- `true`, `false`, or `none`;
- a type or an enum's member as a value, and a member or distinct type
  made of a constant, as `Arch::X86{ bits = 64 }`;
- a list or an object block of constants;
- the name of a binding not declared `mut` whose value is a constant,
  wherever it is declared, including through an import.

```gcsl
let limit = 30
let doubled = limit * 2

#[timeout(limit)] test a() { … }      # a constant
#[timeout(doubled)] test b() { … }    # error: not a constant
```

A call, an operator, a lambda, and an interpolated string are not
constants. Neither is an argument that a call would wrap in a thunk.
A default can't depend on another parameter. The error says which part
of an argument isn't constant.

Within an object, a field can use the value of an earlier field. The
property converts its arguments to the parameters' types as a call does.

```gcsl
property timing(window: { start: Float; end: Float })
let start = 99
#[timing({ start = 2; end = start })] fn deploy(): Int { start }
deploy
```

The property holds `{ window = { start = 2.0; end = 2.0 } }`. Both
fields use the object's `start`. Calling `deploy()` gives `99`.

If converting a definition's property fails, the program fails to load.
For example, a parameter of type `Float` can't take an integer too large
for a finite `Float`.

## The value of a property

Read by its name, a property is a value of type `Property<P>`, where `P`
is what reading it from a declaration gives:

| Declared | `P` |
|---|---|
| `property timeout(seconds: Int)` | `{ seconds: Int }?`: its arguments, or `none` where it isn't put |
| `property repeated tag(name: String)` | `List<{ name: String }>`: each use's, in the order written |

So a function can take any property and give what it holds, typed by the
declaration:

```gcsl
fn read<P>(property: Property<P>, fallback: P): P { … }
```

Two values of a property are equal when they are the same declaration.

## Properties and identity

Properties are not part of a definition's identity. Changing
`#[timeout(30)]` to `#[timeout(60)]` doesn't change what a body
computes, so two bodies that differ only in their properties are one
piece of work. A kind that wants a property to count, such as a target
architecture, reads it and passes it on in what it does.

Use `inspect.property(f, p)` to read property `p` on definition `f`.
You can also read it from the thunk a kind receives. See
[Inspecting GCSL Values](~gcsl2/language/inspection) for a test runner
that reads a timeout. A host can read the properties without running
the program.

See [Kinds](~gcsl2/language/kinds) for definitions written with a kind.
