---
title: Design choices
type: concept
description: Why GCSL works the way it does, and what each choice costs.
---

You don't need this page to use GCSL. It's for when you are deciding whether GCSL suits you, or wondering why something
is the way it is.

## Values wait until they're needed

A file can describe everything there is, and each use pays for its own part. A build tool can load a thousand packages
and work out only the one you asked for. Something broken in a part that nobody needs doesn't stop you.

It costs you some certainty about when things happen. An error can turn up later than you'd expect, and `debug` may
print in a surprising order. [Errors in values nobody needs](~gcsl/errors/errors-in-values-nobody-needs) has the rules
that keep this in hand.

## Doing is marked

Since most code runs whenever it's needed, or never, code that acts on the world has to be kept apart from it. `->` does
that, and the checker makes sure of it. A bonus is that you can see from a function's first line whether it's safe to
call.

It costs you an arrow on every function that prints something, and on every function that calls one of those.

## Types are checked first, and mostly worked out

Mistakes are cheapest before anything has run, above all in a script that copies and deletes files. So everything is
checked. You write types where they say something to the reader, and GCSL works out the rest.

It costs you a few arguments with the checker, which now and then can't see that something is safe. Then you add a check
or a type.

## Missing fields are errors

If a function takes `{ from: String; days: Int }`, an object without `days` is an error, and you find out before
anything runs. An object with more fields than that is fine, and the function doesn't see them. So one object can serve
several functions. Only if you write the object out in the call is an extra field an error, since nobody else could use
it.

It costs you a `?` on each field that may be left out. It also means that a misspelt name for such a field [can go
unnoticed](~gcsl/limits#not-checked-before-the-program-runs).

## A file is an object

There's no separate syntax for settings, modules and objects. A file with three fields is an object with three fields,
and a folder is an object of what its files declare. What you learn about one works for all of them.

It costs you a `let` in front of names that others shouldn't see.

## Changing a value has its own sign

`=` always makes something, and `:=` always changes something. So a misspelt name can't quietly make a new variable, and
you can find every change by looking for one sign. The values themselves never change, only what a name stands for.

It costs you a `mut` when you make the name.

## Only booleans are true or false

An empty list isn't false, and 0 isn't either. You write the question that you mean: `list.isEmpty()`, or `count == 0`.

It costs you a few more characters.

## No infinity, and no "not a number"

A calculation that has no answer is an error, at the place where it went wrong. In many languages it would give a
strange value, and you'd find that much later.

It costs you a check before you divide.

## Whole numbers have no limit

They can't overflow. `7 / 2` is 3.5, because that's what the sign means to people, and `7 // 2` is there for when you
want 3.

It costs some speed in heavy arithmetic, which isn't what GCSL is for.

## Spaces around operators

Many things have names like `my-photos`, so a name can contain `-` and `+`. In return, `a - b` needs its spaces.

It costs you an error message or two until you're used to it. The message shows the fix.

## A few errors that you can name

A function's errors are part of its type, although you don't have to write them. So a `catch` can be checked: GCSL tells
you if you forgot one, or if it can't happen.

It costs you an `else => throw err` when you only care about one of several.

## Tools add their own words

A build tool can have a `build` and a test runner a `test`, without GCSL knowing about either. That's what
[kinds](~gcsl/tests-builds-and-other-kinds/declare-a-kind) are for.

It costs you a look at the tool's own docs, to see what its words mean.
