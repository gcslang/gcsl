---
title: Time
type: reference
description: How to work with durations and points in time, read the clock,
  and wait for a duration.
related:
  - gcsl2/language/modules
---

Import `Duration` for a length of time and `Instant` for a point in time.
Both keep whole nanoseconds. Arithmetic on them works without a host
clock.

```gcsl
import Duration, Instant from "time"

let start = Instant.fromUnix(-1)
let wait = Duration.parse("1h30m")
let finish = start + wait
assert finish - start == Duration.minutes(90)
assert wait / Duration.hours(1) == 1.5
```

## Durations

Construct a duration with `Duration.milliseconds(n)`, `.seconds(n)`,
`.minutes(n)`, `.hours(n)`, or `.days(n)`. A day is 24 hours. Read the
result as a `Float` with `inMilliseconds()`, `inSeconds()`, `inMinutes()`,
`inHours()`, or `inDays()`. Read `nanoseconds` for the exact integer.

`Duration.parse(text)` accepts a sequence of amounts in days (`d`),
hours (`h`), minutes (`m`), seconds (`s`), milliseconds (`ms`),
microseconds (`us`), and nanoseconds (`ns`). A leading sign applies to
the whole duration. Each amount must give a whole number of nanoseconds.
Invalid text throws `Error::Parse`. Interpolating a duration gives text
you can parse again.

Add or subtract durations, negate one, or multiply or divide one by
a number. Constructors and scaling take an `Int` or a `Float`. They
round to the nearest nanosecond, with ties away from zero. Dividing
two durations gives their ratio as a `Float`.

## Instants

`Instant.fromUnix(seconds)` counts from the beginning of 1970 in UTC.
`instant.unix()` gives the seconds as a `Float`. Add or subtract a
duration to move an instant. Subtract one instant from another to get
the duration between them.

`Instant.parse(text)` reads a calendar date and time with a UTC offset.
Use `Z` for UTC or give a signed offset such as `+05`, `+0530` or
`+05:30`. Interpolation gives the same instant in UTC.

```gcsl
import Instant from "time"

let t = Instant.parse("1970-01-01T05:30:00.000000001+05:30")
assert "{t}" == "1970-01-01T00:00:00.000000001Z"
```

Give the year as four digits, or use a sign and at least four digits
for an extended year. Invalid dates, missing offsets, leap seconds, and
fractions that need more than nanosecond precision throw `Error::Parse`.

## The host clock

Import `"time"` to read the clock with `time.now()` or wait with
`time.sleep(duration)`. Both operations are ordered. An embedding
application supplies them through its host bindings.
