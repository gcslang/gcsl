---
title: Paths
type: concept
description: How to join paths, change file names, and compare components without
  accessing a file system.
related:
  - gcsl2/language/modules
---

Use a `Path` to describe a place, even on another computer. Constructing
one preserves the spelling of the string. None of its methods look at
the file system.

```gcsl
import Path from "path"

let report = Path("build") / "reports" / "summary.txt"
assert report.name() == "summary.txt"
assert report.stem() == "summary"
assert report.extension() == "txt"
assert report.withExtension("html") == Path("build/reports/summary.html")
assert report.withName("index.html") == Path("build/reports/index.html")
assert report.parent() == Path("build/reports")
```

The right operand of `/` can be a string or another path. An absolute
right operand throws `Error::InvalidArgument`. The root and a bare name
have no parent. A leading dot alone does not introduce an extension, so
`Path(".profile").extension()` gives `none`.

`parts()` skips empty components and keeps a leading slash as a separate
component. `isAbsolute()` tests for that slash. `startsWith(base)` compares
whole components. `relativeTo(base)` removes a matching prefix or throws
`Error::InvalidArgument`.

```gcsl
import Path from "path"

let path = Path("/usr//bin/../share")
assert path.parts() == ["/", "usr", "bin", "..", "share"]
assert path.startsWith("/usr")
assert not path.startsWith("/us")
assert path.normalize().relativeTo("/usr") == Path("share")
```

Equality compares the text. Use `normalize()` to remove repeated slashes,
drop `.` components, and resolve `..` where possible. This cannot tell you
where a symbolic link leads.
