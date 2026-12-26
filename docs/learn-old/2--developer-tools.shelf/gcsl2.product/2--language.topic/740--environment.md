---
title: Script Arguments and Environment
type: concept
description: How to pass arguments to a script and read its environment.
related:
  - gcsl2/language/streams
---

Import `"env"` to read the arguments, environment, and platform the
program started with. For example, save this as `target.gcsls`.

```gcsl
import "env"

let target = env.args().first() ?? env.get("TARGET") ?? env.platform().arch
print(target)
```

Running `gcsl2 run target.gcsls arm64` prints `arm64`. To pass an option
to the script, write `--` before it, as in
`gcsl2 run target.gcsls -- --version`. Neither the script name nor the
separator appears in `env.args()`.

`env.platform()` gives an object with `os` and `arch` strings.
`env.get(name)` gives the value or `none`. `env.all()` gives all variables
whose names and values are text, indexed by name. These values stay the
same throughout a run.
