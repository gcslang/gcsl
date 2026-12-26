---
title: Answer later
type: how-to
description: Let slow functions run while the program goes on, so that several can be under way at once.
---

A function of yours that takes a while holds everything up, because a request runs on one thread. Instead, it can answer
at once that the result comes later. The program goes on with whatever doesn't need that result.

## Promise an answer

```rust file="/crates/gcsl2/examples/docs/later.rs" region=bind
```

[`call.pending()`](gcsl2::OperationCall::pending) gives two things. You return the first, and use the second to give the
answer, once and from any thread. [`fulfil.value(…)`](gcsl2::Fulfil::value) gives a result, and
[`fulfil.error(…)`](gcsl2::Fulfil::error) throws. If you drop it, the answer never comes.

## Wait for them

When the request can't get any further, it stops with [`Stop::Waiting`](gcsl2::Stop::Waiting), and a **demand** for each
answer that it still needs. Wait until one of them arrives, and run it again:

```rust file="/crates/gcsl2/examples/docs/later.rs" region=run
```

With three calls that take 200 milliseconds each, this program is done in a little over 200:

```gcsl file="/crates/gcsl2/examples/docs/sizes.gcsls"
```

**Don't wait for all of them.** Run the request as soon as one arrives. It may start more work that depended on that
one.

A request can move to another thread while it's stopped. To give up, drop it.

## Work that has to stay in order

A program may go on past an [ordered](~gcsl/when-code-runs/ordered-code) call that hasn't been answered, and make the
next one. Then it's up to you to do the work in order:

1. In your function, [`call.order()`](gcsl2::OperationCall::order) gives a number that counts up, and the line that it
   counts on. Do the work of one line in the order of its numbers.
2. If a call fails, answer it with the error, and run the request again.
3. After each stop, [`request.overtaken()`](gcsl2::Request::overtaken) lists the calls that shouldn't happen any more,
   because an earlier one failed. Skip them.

If you do the work before you return, as on the [other pages](~gcsl/embedding/add-your-own-functions), none of this
matters.

## Look without doing

[`Bindings::nothing()`](gcsl2::Bindings::nothing) leaves every call waiting. You can read whatever the program works out
by itself, and a demand tells you where it would have reached outside.

[`bindings.defer_all()`](gcsl2::Bindings::defer_all) does that for the functions that you haven't bound. Each demand
then has the call, with its arguments, in [`deferred_call()`](gcsl2::Demand::deferred_call).
[`take_fulfil()`](gcsl2::Demand::take_fulfil) lets you answer it. That's useful if you'd rather decide in one place than
bind each function.
