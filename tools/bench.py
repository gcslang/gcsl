"""Compare built gcsl2 binaries on generated programs, checking each result.

Run from the repository root with Python 3.10+. Pass two release binaries to
alternate their order. Timings include process startup, checking and execution.
Use the scale and session examples for whole-module measurements.
"""

import argparse
import json
import re
import statistics
import subprocess
import tempfile
import time
from pathlib import Path


def records(n):
    rows = "[" + ", ".join(f"{{ a = {i} }}" for i in range(n)) + "]"
    yield "annotated", f"let xs: List<{{ a: Int }}> = {rows}\nxs[0].a", "0"
    yield "convert", f"let xs: List<{{ a: Float }}> = {rows}\nxs[0].a", "0.0"
    yield "position", f"let xs = {rows}\nxs[0].a", "0"
    yield "spread", f"let xs = {rows}\nlet ys = [...xs]\nys[0].a", "0"
    yield "dynamic", f"let xs = {rows}\nlet i: Int = 0\nxs[i].a", "0"
    fields = "; ".join(f"v{i} = {i}" for i in range(n))
    yield "wide", f"let record = {{ {fields} }}\nrecord.v{n-1}", str(n - 1)
    # Force each method call, both on the complete object and on a
    # narrowed view whose field order differs from the runtime object.
    calls = " + ".join(["record.len()"] * 64)
    yield "view", f"let record = {{ {fields} }}\n{calls}", str(64 * n)
    visible = (n + 1) // 2
    subset = "; ".join(f"v{i}: Int" for i in reversed(range(visible)))
    narrowed = f"match record {{ {{ {subset} }} => {calls}; else => -1 }}"
    yield "narrowed", f"let record: Any = {{ {fields} }}\n{narrowed}", str(64 * visible)
    schema = 'fn ensure<T: { name: String }>(item: T): T { item }\n'
    pkg = f'let pkg = {{ name = "core"; flags = 1; deps = ["a", "b"]; {fields} }}\n'
    calls = ", ".join(["ensure(pkg).flags"] * n)
    yield "generic", schema + pkg + f"[{calls}][0]", "1"


def unions(n):
    # No single field identifies a row in the grid. Repeating the grid
    # adds exact duplicates, reversing fields changes only the layout,
    # and a nonliteral last row can absorb several earlier ones.
    def program(rows, prefix=""):
        return prefix + "let xs = [" + ", ".join(rows) + "]\nlet i: Int = 0\nxs[i].a"

    def row(i, a, reverse=False):
        kind = f'kind = "k{i % 16}"'
        return f"{{ a = {a}\n{kind} }}" if reverse else f"{{ {kind}\na = {a} }}"

    yield "unique", program(row(i, i) for i in range(n)), "0"
    yield "grid", program(row(i, i // 16) for i in range(n)), "0"
    yield "repeats", program(row(i, i // 32) for i in range(n)), "0"
    yield "reordered", program(row(i, i // 16, i % 3 == 0) for i in range(n)), "0"
    mixed = [row(i, i // 16) for i in range(n - 1)] + [row(n - 1, "j")]
    yield "broad", program(mixed, "let j: Int = 0\n"), "0"
    for name, meta in [
        ("broad-column", lambda i: "j"),
        ("mixed-column", lambda i: str(i) if i % 3 else "j"),
        ("nested", lambda i: f'["dep-{i % 5}", "dep-{i % 3}"]\nversion = j'),
    ]:
        rows = (f'{{ kind = "k{i % 16}"\na = {i // 16}\nmeta = {meta(i)} }}' for i in range(n))
        yield name, program(rows, "let j: Int = 0\n"), "0"
    for name, key, read in [
        ("record-key", lambda i: row(i, i // 16), ".a"),
        ("tuple-key", lambda i: f'["k{i % 16}", {i // 16}]', "[1]"),
    ]:
        rows = ", ".join(f"{{ key = {key(i)}; version = j }}" for i in range(n))
        yield name, f"let j: Int = 0\nlet xs = [{rows}]\nxs[j].key{read}", "0"
    yield "constant", program(row(0, 0) for _ in range(n)), "0"


def collections(n):
    append = f"let mut xs: List<Int> = []\nfor i in 0..{n} {{ xs := xs + [i] }}"
    yield "append", append + "\nxs.len()", str(n)
    views = "let mut xs: List<Int> = []\nlet mut sum = 0\n"
    views += f"for i in 0..{n} {{ xs := xs + [i]; sum += xs[-1..][0] }}\nsum"
    yield "append-slice", views, str(n * (n - 1) // 2)
    yield "collect", f"let xs: List<Int> = for i in 0..{n} {{ i }}\nxs.len()", str(n)
    even = f"let xs = (0..{2*n}).toList().filter(x => x % 2 == 0)\nlet mut sum = 0\n"
    total = str(n * (n - 1))
    yield "index", even + f"for i in 0..{n} {{ sum += xs[i] }}\nsum", total
    yield "get", even + f"for i in 0..{n} {{ sum += xs.get(i) ?? -1 }}\nsum", total
    yield "slice", even + f"for i in 0..{n} {{ sum += xs[i..=i][0] }}\nsum", total
    yield "prefix", even + f"for i in 0..{n} {{ sum += xs[..=i][i] }}\nsum", total
    yield "iterate", even + "for x in xs { sum += x }\nsum", total
    width = max(1, n // 2)
    windows = f"let xs = (0..{n}).toList().filter(x => x >= 0)\nxs.windows({width}).len()"
    yield "windows", windows, str(n - width + 1)
    count = max(1, n // 10)
    spread = ", ".join(["...tail"] * count)
    source = f"let xs = (0..{n}).toList().filter(x => x >= 0)\nlet tail = [42]\n"
    yield "spread-tail", source + f"let ys = [...xs, {spread}]\nys.len()", str(n + count)
    # Sequential reads extend the reached prefix. A short slice mustn't
    # rescan it just to check if the list's length is now known.
    head = f"for x in xs {{ sum += x + xs.take(1)[0]; if x == {2*(n-1)} {{ break }} }}\nsum"
    yield "iterate-head", even + head, total


def strings(n):
    piece = 'prefix-{i}/source-v{i}'
    size = sum(len(f"prefix-{i}/source-v{i}") for i in range(n))
    names = f'let mut count = 0\nfor i in 0..{n} {{ let s = "{piece}"; count += s.len() }}'
    yield "paths", names + "\ncount", str(size)
    # Include a long unmodified input such as a generated include path.
    path = "package/lib/" * 1024
    prefix = f'let path = "{path}"\nlet mut same = 0\n'
    for name, expression in [
        ("interpolate-path", '"{path}"'),
        ("join-empty", 'path + ""'),
    ]:
        source = prefix + f'for i in 0..{n} {{ if {expression} == path {{ same += i }} }}\nsame'
        yield name, source, str(n * (n - 1) // 2)
    for name, expression in [
        ("interpolate", '"{s}' + piece + '"'),
        ("concatenate", 's + "' + piece + '"'),
    ]:
        source = f'let mut s = ""\nfor i in 0..{n} {{ s := {expression} }}\ns.len()'
        yield name, source, str(size)
    text = "pkg/β📦" * 4096
    start = f"i * 8 % {len(text) - 6}"
    loops = f'let t = "{text}"\nlet mut count = 0\nfor i in 0..{n} '
    yield "unicode-window", loops + f"{{ count += t[{start}..{start} + 6].len() }}\ncount", str(6 * n)
    lengths = f'let t = "é/📦".repeat(120000)\nlet mut count = 0\nfor _i in 0..{n} '
    yield "unicode-length", lengths + "{ count += t.len() }\ncount", str(360000 * n)
    byte_loop = f'let b = "{text}".toBytes()\nlet mut count = 0\nfor _i in 0..{n} '
    yield "whole-bytes", byte_loop + "{ count += b[..].len() }\ncount", str(len(text.encode()) * n)


def catalogue(directory, recipes):
    """Sample legacy recipe metadata as data only, without running any recipe."""
    groups, expected, packages, versions, names = [], [], {}, [], []
    (directory / "mod.gcsl").write_text("")
    for path in sorted(recipes.glob("*/package.gcsl")):
        build = path.with_name("build.gcsl")
        source = build.read_text() if build.is_file() else ""
        literal = re.search(r'^version = "([A-Za-z0-9.+_-]+)"', source, re.M)
        version = literal[1] if literal else "local"
        # Only interpolate restricted tokens. Quoted keys approximate
        # dependency lists without interpreting computed declarations.
        parts = re.split(r"^def package ([A-Za-z0-9_.+-]+)\(\)", path.read_text(), flags=re.M)
        rows = []
        for name, body in zip(parts[1::2], parts[2::2]):
            deps = re.findall(r'"([A-Za-z0-9_.+-]+)"\s*=', body)
            rows.append(f'{{ name = "{name}"; version = "{version}"; deps = {json.dumps(deps)} }}')
            expected.append(f"{name}-{version} {','.join(deps)}")
            # Several recipes can declare the same output. Retain all of
            # them in the object workloads, in the original source order.
            packages[f"{name}@{len(packages)}"] = rows[-1]
            versions.append(version)
            names.append(name)
        if rows:
            group = f"p{len(groups):04}"
            (directory / group).mkdir()
            (directory / group / "outputs.gcsl").write_text("packages = [" + ",\n".join(rows) + "]")
            groups.append((group, rows))
    if not groups:
        raise ValueError(f"no literal package declarations in {recipes}/*/package.gcsl")
    print(f"{len(expected)} declarations from {len(groups)} recipes")
    imports = "".join(f"import {group}\n" for group, _ in groups)
    spreads = ",\n".join(f"...{group}.packages" for group, _ in groups)
    flat = ",\n".join(row for _, rows in groups for row in rows)
    result = 'for p in packages { "{p.name}-{p.version} {p.deps.join(",")}" }'
    typed = ": List<{ name: String; version: String; deps: List<String> }>"
    for name, annotation in [("inferred", ""), ("typed", typed)]:
        for suffix, prefix, values in [("", "", flat), ("-imports", imports, spreads)]:
            text = f"{prefix}let packages{annotation} = [{values}]\n{result}"
            yield name + suffix, text, json.dumps(expected)

    # A generic helper should see the precise union of the packages,
    # including their dependency tuples, without rebuilding each row.
    require = "fn require<T: { name: String; version: String; deps: List<String> }>(x: T): T { x }\n"
    data = f"let packages = [{flat}]\n"
    check = require + data
    yield "generic-for", check + "for p in packages { require(p).name }", json.dumps(names)
    yield "generic-map", check + "packages.map(p => require(p).name)", json.dumps(names)
    # Infer the same precise element type when accepting a whole list.
    count = "fn count<T>(items: List<T>): Int { items.len() }\n"
    yield "generic-list", count + data + "count(packages)", str(len(names))
    yield "group-versions", data + "packages.group(p => p.version).keys().len()", str(len(set(versions)))

    fields = ";\n".join(f"[{json.dumps(key)}] = {row}" for key, row in packages.items())
    code = f"let packages = {{ {fields} }}\n"
    keys = list(packages)
    chosen = ", ".join(map(json.dumps, keys[::2]))
    yield "entries", code + "packages.entries().len()", str(len(keys))
    yield "pick", code + f"packages.pick({chosen}).keys()", json.dumps(keys[::2])
    yield "omit", code + f"packages.omit({chosen}).keys()", json.dumps(keys[1::2])
    probes = keys[::max(1, len(keys) // 64)]
    calls = ", ".join(f"packages.has({json.dumps(key)})" for key in probes)
    # Check a miss as well, with a key whose absence is decided at run time.
    probe = code + 'let absent: String = "missing"\n' + f"[{calls}, packages.has(absent)]"
    yield "membership", probe, json.dumps([True] * len(probes) + [False])
    gets = ", ".join(f"packages.get({json.dumps(key)}) is None" for key in probes)
    probe = code + 'let absent: String = "missing"\n' + f"[{gets}, packages.get(absent) is None]"
    yield "get", probe, json.dumps([False] * len(probes) + [True])
    reads = ",\n".join(f"packages[{json.dumps(key)}].version" for key in keys)
    yield "versions", code + f"[{reads}]", json.dumps(versions)


def arguments(n):
    # Keep the amount of argument syntax roughly fixed as the signature grows.
    params = ", ".join(f"_p{i}: Int" for i in range(n))
    declaration = f"fn select({params}): Int {{ _p0 }}\n"
    for case in ("positional", "named"):
        args = ", ".join(
            str(i) if case == "positional" else f"_p{i} = {i}" for i in reversed(range(n))
        )
        calls = ", ".join([f"select({args})"] * max(1, 24576 // n))
        yield case, declaration + f"[{calls}][0]", str(n - 1 if case == "positional" else 0)


def definitions(directory, n):
    # Checking a module asks for every answer. Put the caller on either
    # side of the callee, and include a wide independent control.
    for case in ("independent", "forward", "reverse", "merged", "captured", "recursive"):
        with tempfile.TemporaryDirectory(dir=directory) as module:
            path = Path(module)
            (path / "mod.gcsl").write_text("version = 3\n" if case == "merged" else "")
            if case == "recursive":
                # One shallow, mutually recursive group. Only check it.
                calls = ", ".join(f"f{i}()" for i in range(n))
                functions = [f"fn root(): Int {{ [{calls}].len() }}\n"]
                functions.extend(f"fn f{i}(): Int {{ root() }}\n" for i in range(n))
            else:
                # Reading a field makes the chain depend on the directory's
                # statements. Check each function with the fields above it.
                leaf = "base = 1\nfn f0(): Int { base }\n" if case == "captured" else "fn f0(): Int { 1 }\n"
                functions = [leaf]
                for i in range(1, n):
                    body = "1" if case == "independent" else f"f{i-1}()"
                    functions.append(f"fn f{i}(): Int {{ {body} }}\n")
            if case == "reverse":
                functions.reverse()
            (path / "functions.gcsl").write_text("".join(functions))
            yield case, path, 0


def effects(directory, n):
    for case in ("independent", "chain"):
        with tempfile.TemporaryDirectory(dir=directory) as module:
            path = Path(module)
            (path / "mod.gcsl").write_text("fn step(n: Int) -> Int { n }\n")
            for i in range(n):
                value = f"n{i-1}" if case == "chain" and i else "1"
                (path / f"f{i:06}.gcsl").write_text(f"n{i} = step({value})\n")
            yield case, path, n - 1 if case == "chain" else 0


def imports(directory, n):
    with tempfile.TemporaryDirectory(dir=directory) as module:
        path = Path(module)
        (path / "mod.gcsl").write_text("")
        (path / "common").mkdir()
        (path / "common" / "package.gcsl").write_text('name = "example"\n')
        for case in ("shared", "distinct"):
            for i in range(n):
                alias = "lib" if case == "shared" else f"lib{i}"
                (path / f"p{i:06}.gcsl").write_text(
                    f"import common as {alias}\noutput{i} = {alias}.name\n"
                )
            yield case, path, 0


def run(path, binaries, repeat, expected, warnings=None):
    elapsed = {binary: [] for binary in binaries}
    command = "run" if warnings is None else "check"
    diagnostics = None
    for i in range(repeat):
        for binary in (binaries if i % 2 == 0 else reversed(binaries)):
            start = time.perf_counter()
            result = subprocess.run(
                [binary, command, path], capture_output=True, text=True, timeout=120
            )
            elapsed[binary].append((time.perf_counter() - start) * 1000)
            if result.returncode or result.stdout.strip() != expected:
                raise RuntimeError(f"{binary}: {result.stdout!r} {result.stderr!r}")
            if diagnostics is None:
                diagnostics = result.stderr
                warning = "warning: this is an effect at the top level"
                if diagnostics.count(warning) != (warnings or 0) or (not warnings and diagnostics):
                    raise RuntimeError(f"{binary}: unexpected diagnostics {diagnostics[:250]}")
            elif result.stderr != diagnostics:
                raise RuntimeError(f"{binary}: diagnostics differ from the first run")
    return [round(statistics.median(times), 2) for times in elapsed.values()]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="+")
    parser.add_argument("--repeat", type=int, default=3)
    choice = parser.add_mutually_exclusive_group()
    choice.add_argument("--suite", choices=("records", "collections", "unions", "effects",
                                           "definitions", "strings", "imports", "arguments", "both"), default="both")
    choice.add_argument("--catalogue", type=Path, help="read metadata from a Peios pkgs checkout")
    parser.add_argument("--sizes", nargs="+", type=int)
    args = parser.parse_args()
    if args.repeat < 1 or any(n < 1 for n in args.sizes or []):
        parser.error("sizes and repeat count must be positive")
    if args.catalogue and args.sizes:
        parser.error("--catalogue uses the size of the supplied catalogue")
    binaries = [path.resolve(strict=True) for path in args.binaries]
    print("median ms", *binaries)
    with tempfile.TemporaryDirectory(dir="target") as directory:
        path = Path(directory) / "bench.gcsls"
        if args.catalogue:
            for name, text, expected in catalogue(Path(directory), args.catalogue):
                path.write_text(text)
                print(name, *run(path, binaries, args.repeat, expected), flush=True)
            return
        modules = {suite.__name__: suite for suite in (effects, definitions, imports)}
        if generate := modules.get(args.suite):
            for n in args.sizes or [500, 1000, 2000]:
                for name, path, warnings in generate(directory, n):
                    times = run(path, binaries, args.repeat, "", warnings)
                    print(name, n, *times, flush=True)
            return
        selected = ("records", "collections") if args.suite == "both" else (args.suite,)
        for suite, sizes in [
            (records, [500, 1000, 2000]),
            (collections, [2000, 4000, 8000]),
            (strings, [2000, 4000, 8000]),
            (arguments, [512, 4096, 8192]),
            (unions, [500, 1000, 2000]),
        ]:
            if suite.__name__ not in selected:
                continue
            for n in args.sizes or sizes:
                for name, text, expected in suite(n):
                    path.write_text(text)
                    print(name, n, *run(path, binaries, args.repeat, expected), flush=True)


if __name__ == "__main__":
    main()
