---
title: Glossary
type: reference
description: The words that these pages use for the parts of GCSL.
---

Where another page uses a word from this list, it has a dotted line under it. Point at it to see what it means.

:::glossary
Block
: Code between braces. It gives an object if it has fields, and its last expression if it doesn't. A file is one too.

Definition
: Something written with a kind in place of `fn`, such as a test or a build.

Distinct type
: A type of its own that is made from another one. A `Days` made from `Int` isn't interchangeable with any other number.

Embedding
: Running GCSL inside another program, which decides what the code can reach.

Enum
: A family of types with one name, such as `Target`, with members like `Target::Disk`.

Extern
: Marks a function or a type that the host supplies.

Field
: A named value in an object.

Generic
: Working with any type. A generic function has type parameters, such as the `T` in `fn first<T>(…)`.

Host
: The program that embeds GCSL. For a script, it's the `gcsl2` command.

Kind
: A word such as `test` that a tool or a file of yours adds, and that you use in place of `fn`.

Library
: A module from outside your project, imported by its name in quotes.

Member
: One of the types in an enum.

Method
: A function that you call on a value with a dot.

Module
: A folder with a `mod.gcsl` in it, together with everything inside.

Ordered
: Running exactly where it's written, once. Code that acts on the world is ordered, and the functions that hold it are
  marked with `->`.

Property
: A note attached to a declaration, such as `#[timeout(30)]`, for a kind or a tool to read.

Script
: A file that ends in `.gcsls`. It stands alone, even inside a module.

Spread
: `...` in front of an object or a list, which copies everything in it to where you are.

Thunk
: Code that has been handed over without being run. Calling it gives the value.

Trait
: A list of methods that a type can have. Code can ask for the trait and take every type that has it.

Type parameter
: A stand-in for a type, such as `T`, that gets filled in when a generic function or type is used.

Union
: A type that allows either of several, such as `Int | String`.
:::
