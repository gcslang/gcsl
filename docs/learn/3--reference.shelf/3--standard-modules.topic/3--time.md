---
title: Time
type: reference
description: Points in time, lengths of time, the clock, and waiting.
---

`"time"` has two types. An `Instant` is a point in time, and a `Duration` is how long something takes:

```gcsl
import Duration, Instant from "time"

let last = Instant.parse("2026-03-01T22:00:00Z")
let every = Duration.days(7)

"The next backup is at {last + every}"
```

```gcsl result
"The next backup is at 2026-03-08T22:00:00Z"
```

## Lengths of time

Make one with `Duration.milliseconds`, `seconds`, `minutes`, `hours` or `days`, or read it from text. A day is always 24
hours.

```gcsl
import Duration from "time"

let wait = Duration.parse("1h30m")

[wait.inMinutes(), wait / Duration.hours(1), wait > Duration.seconds(90)]
```

```gcsl result
[90.0, 1.5, true]
```

- **Units in text** are `d`, `h`, `m`, `s`, `ms`, `us` and `ns`. A duration in a string looks the same: `"{wait}"` is
  `"1h30m"`.
- **You can** add and subtract durations, compare them, and multiply or divide one by a number. Dividing one by another
  gives a number.
- **To get a number,** use `inMilliseconds()`, `inSeconds()`, `inMinutes()`, `inHours()` or `inDays()`.

## Points in time

`Instant.parse` needs a date, a time and an offset, such as `Z` or `+05:30`. In a string, an instant is always shown in
UTC.

```gcsl
import Instant from "time"

let start = Instant.parse("2026-03-01T09:00:00+01:00")
let end = Instant.parse("2026-03-01T08:45:30Z")

["{start}", "{end - start}"]
```

```gcsl result
["2026-03-01T08:00:00Z", "45m30s"]
```

`Instant.fromUnix(seconds)` and `unix()` convert from and to the seconds since the start of 1970. Add or subtract a
duration to move an instant, and subtract one instant from another to get the time between them.

There are no calendars or time zones: nothing gives you the month, or the same time tomorrow where the clocks change.

## The clock

```gcsl no_run
import "time"

let start = time.now()
time.sleep(time.Duration.seconds(2))

print("It took {time.now() - start}")
```

`now` and `sleep` are [ordered](~gcsl/when-code-runs/ordered-code). `now` reads the computer's clock, which somebody may
set while you're measuring. That's fine for a message like this one, and not for anything that has to be exact.

Both types hold whole nanoseconds, in the field `nanoseconds`.
