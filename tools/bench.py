"""Compare built gcsl2 binaries on generated programs, checking each result.

Run from the repository root with Python 3.10+. Pass two release binaries to
alternate their order. Timings include process startup, checking and execution.
Use the scale and session examples for whole-module measurements.
"""

import argparse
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
    for name, key, field in [
        ("record-key", lambda i: row(i, i // 16), "a"),
        ("tuple-key", lambda i: f'["k{i % 16}", {i // 16}]', None),
    ]:
        rows = ", ".join(f"{{ key = {key(i)}; version = j }}" for i in range(n))
        read = f".{field}" if field else "[1]"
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


def definitions(directory, n):
    # Checking a module asks for every answer. Put the caller on either
    # side of the callee, and include a wide independent control.
    for case in ("independent", "forward", "reverse", "merged"):
        with tempfile.TemporaryDirectory(dir=directory) as module:
            path = Path(module)
            (path / "mod.gcsl").write_text("version = 3\n" if case == "merged" else "")
            functions = ["fn f0(): Int { 1 }\n"]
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
    parser.add_argument("--suite", choices=("records", "collections", "unions", "effects",
                                            "definitions", "strings", "imports", "both"), default="both")
    parser.add_argument("--sizes", nargs="+", type=int)
    args = parser.parse_args()
    if args.repeat < 1 or any(n < 1 for n in args.sizes or []):
        parser.error("sizes and repeat count must be positive")
    binaries = [path.resolve(strict=True) for path in args.binaries]
    print("median ms", *binaries)
    with tempfile.TemporaryDirectory(dir="target") as directory:
        modules = {suite.__name__: suite for suite in (effects, definitions, imports)}
        if generate := modules.get(args.suite):
            for n in args.sizes or [500, 1000, 2000]:
                for name, path, warnings in generate(directory, n):
                    times = run(path, binaries, args.repeat, "", warnings)
                    print(name, n, *times, flush=True)
            return
        path = Path(directory) / "bench.gcsls"
        selected = ("records", "collections") if args.suite == "both" else (args.suite,)
        for suite, sizes in [
            (records, [500, 1000, 2000]),
            (collections, [2000, 4000, 8000]),
            (strings, [2000, 4000, 8000]),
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
