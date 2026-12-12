"""Measure real GCSL2 LSP responses over stdio, checking each answer.

Run from the repository root with Python 3.10+ and one or more release
binaries. For module hovers, first generate a module with the scale example
and pass e.g. --member target/m1000/pkgs/p0500/a.gcsl. Use --grid 1000
to time opening a record union and hovering its field. Use --wide-fields 3200
to check inferred and annotated records. Use --packages 250 to edit a package
version and hover in a dependent package. Use --diagnostics 600 to open many
unsaved documents and wait for all diagnostic notifications, or --references
6000 to measure UTF-16 positions on a long line. No edits are saved.
"""

import argparse
import asyncio
import json
import statistics
import tempfile
import time
from pathlib import Path


def wide_records(root, count):
    """One object per module. Keep each declaration on one line."""
    fields = "; ".join(f"v{i} = {i}" for i in range(count))
    types = "; ".join(f"v{i}: Int" for i in range(count))
    for case in ("inferred", "annotated"):
        path = root / case / "mod.gcsl"
        path.parent.mkdir()
        declaration = f"type Record = {{ {types} }}\n" if case == "annotated" else ""
        annotation = ": Record" if case == "annotated" else ""
        path.write_text(
            f"{declaration}# Package metadata.\n"
            f"record{annotation} = {{ {fields} }}\nread = record.v{count - 1}"
        )
        yield case, path


def packages(root, count, shared):
    """Generate pairs of libraries and applications, optionally sharing a helper."""
    helper = 'fn revision(v: String): String { "{v}-1" }\n'
    release = "revision(version)" if shared else '"{version}-1"'
    (root / "mod.gcsl").write_text(helper if shared else "")
    for i in range(count):
        lib = root / f"lib-{i}"
        app = root / f"app-{i}"
        lib.mkdir()
        app.mkdir()
        (lib / "package.gcsl").write_text(
            f'name = "lib-{i}"\nversion = "1.0"\n'
            f'release = {release}\n'
            'outputs = for suffix in ["", "-devel", "-debug"] {\n'
            '    { id = "{name}{suffix}"; files = ["usr/lib/{name}.so"] }\n'
            '}\n'
        )
        (app / "package.gcsl").write_text(
            f'import lib-{i} as lib\n'
            'pinned = lib.version\n'
            f'name = "app-{i}"\n'
            'needs = for output in lib.outputs { "{output.id} = {lib.release}" }\n'
            'metadata = { id = name; dependencies = needs; license = "MIT" }\n'
        )
    return root / f"lib-{count // 2}" / "package.gcsl"


class Client:
    def __init__(self, server):
        self.server = server
        self.next_id = 0

    def send(self, **body):
        data = json.dumps({"jsonrpc": "2.0", **body}).encode()
        self.server.stdin.write(f"Content-Length: {len(data)}\r\n\r\n".encode() + data)

    async def receive(self):
        raw = await self.server.stdout.readuntil(b"\r\n\r\n")
        headers = dict(line.split(b":", 1) for line in raw.strip().splitlines())
        size = int(headers[b"Content-Length"])
        return json.loads(await self.server.stdout.readexactly(size))

    async def request(self, method, params):
        self.next_id += 1
        self.send(id=self.next_id, method=method, params=params)
        await self.server.stdin.drain()
        while True:
            message = await self.receive()
            if "id" in message:
                if message["id"] != self.next_id or "result" not in message:
                    raise RuntimeError(message)
                return message["result"]

    async def diagnostics(self, root, case, count):
        """Include the server's edit pause and all diagnostic notifications."""
        documents = {}
        for i in range(count):
            if case == "scripts":
                path, prefix = root / f"f{i}.gcsls", ""
            else:
                name = "mod.gcsl" if case == "modules" else "pkg.gcsl"
                path, prefix = root / f"p{i}" / name, "x = "
            documents[path.as_uri()] = (prefix, f"unknown{i}")
        start = time.perf_counter()
        if case == "members":
            self.open((root / "mod.gcsl").as_uri(), "")
        for uri, (prefix, missing) in documents.items():
            self.open(uri, prefix + missing)
        await self.server.stdin.drain()
        pending = set(documents)
        while pending:
            message = await self.receive()
            if message.get("method") != "textDocument/publishDiagnostics":
                raise RuntimeError(message)
            params = message["params"]
            uri = params["uri"]
            prefix, missing = documents[uri]
            diagnostic, = params["diagnostics"]
            if (params.get("version") != 1 or diagnostic["severity"] != 1
                    or f"`{missing}`" not in diagnostic["message"]
                    or diagnostic["range"] != {
                        "start": {"line": 0, "character": len(prefix)},
                        "end": {"line": 0, "character": len(prefix + missing)},
                    }):
                raise RuntimeError(params)
            pending.discard(uri)
        return [(time.perf_counter() - start) * 1000]

    def open(self, uri, text):
        self.send(method="textDocument/didOpen", params={"textDocument": {
            "uri": uri, "languageId": "gcsl2", "version": 1, "text": text
        }})

    async def references(self, path, count, queries):
        """Measure both cold and repeated tokens with a surrogate pair per use."""
        document = {"uri": path.as_uri()}
        source = 'let id = "v"\n[' + ', '.join(['"β📦",id'] * count) + ']'
        # First use at column 7 on the second line, then 10 units apart.
        expected = [0, 4, 2, 0, 1, 1, 7, 2, 0, 0] + [0, 10, 2, 0, 0] * (count - 1)
        times = []
        self.open(document["uri"], source)
        for _ in range(queries + 1):
            start = time.perf_counter()
            tokens = await self.request("textDocument/semanticTokens/full",
                                        {"textDocument": document})
            times.append((time.perf_counter() - start) * 1000)
            if tokens["data"] != expected:
                raise RuntimeError("unexpected UTF-16 token positions or kinds")
        return [times[0], statistics.median(times[1:])]

    async def measure(self, path, method, args):
        watching = args.watched
        caps = {"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": watching}}}
        await self.request("initialize", {"capabilities": caps})
        self.send(method="initialized", params={})
        if watching:
            await self.server.stdin.drain()
            registration = await self.receive()
            if registration.get("method") != "client/registerCapability":
                raise RuntimeError(registration)
            self.send(id=registration["id"], result=None)
        if method in ("scripts", "modules", "members"):
            times = await self.diagnostics(path, method, args.diagnostics)
        elif method == "references":
            times = await self.references(path, args.references, args.queries)
        else:
            times = await self.queries(path, method, args)
        await self.request("shutdown", None)
        self.send(method="exit", params=None)
        await self.server.stdin.drain()
        self.server.stdin.close()
        if await self.server.wait():
            raise RuntimeError("language server failed")
        return times

    async def queries(self, path, method, args):
        text = path.read_text()
        document = {"uri": path.as_uri()}
        opened = time.perf_counter()
        self.open(document["uri"], text)
        target = document
        version = "1.0"
        wide = method in ("inferred", "annotated")
        if method == "packages":
            app = path.parent.with_name(path.parent.name.replace("lib-", "app-")) / path.name
            target = {"uri": app.as_uri()}
            if args.open_all:
                for other in sorted(path.parent.parent.glob("*/package.gcsl")):
                    if other != app and other != path:
                        self.open(other.as_uri(), other.read_text())
            self.open(target["uri"], app.read_text())
            line, column = 1, 2
        elif method == "grid":
            line = text.count("\n")
            column = len("xs[i].")
        elif wide:
            line = text.count("\n")
            column = len("read = record.")
            last = args.wide_fields - 1
            expected = f"v{last}: " + ("Int" if method == "annotated" else str(last))
        elif method == "hover":
            line = next(i for i, s in enumerate(text.splitlines()) if s.startswith("fn twice"))
            column = 4
            if text.count("sum(xs) * 2") != 1:
                raise ValueError(f"{path} is not an a.gcsl generated by scale")
        else:
            line = len(text.splitlines()) - 1
            column = text.splitlines()[line].index("item.name") + len("item.na")
        params = {"textDocument": target, "position": {"line": line, "character": column}}

        async def ask(start=None):
            query = "completion" if method == "completion" else "hover"
            if start is None:
                start = time.perf_counter()
            result = await self.request("textDocument/" + query, params)
            elapsed = 1000 * (time.perf_counter() - start)
            if method == "packages":
                if result["contents"]["value"] != f'pinned: "{version}"':
                    raise RuntimeError(result)
            elif method == "grid":
                if result["contents"]["value"] != "a: 0":
                    raise RuntimeError(result)
            elif wide:
                if result["contents"]["value"] != expected:
                    raise RuntimeError(result)
            elif method == "hover":
                if "twice" not in result["contents"]["value"]:
                    raise RuntimeError(result)
            elif result["items"][0]["textEdit"]["newText"] != "name":
                raise RuntimeError(result)
            return elapsed

        first = await ask(opened if method == "grid" or wide else None)
        hot = [await ask() for _ in range(args.queries)]
        edits = []
        if wide:
            # The annotation changes both the field's type and its definition.
            declared = 0 if method == "annotated" else 1
            offset = text.splitlines()[declared].rindex(f"v{last}")
            definitions = await self.request("textDocument/definition", params)
            starts = [item["range"]["start"] for item in definitions]
            if starts != [{"line": declared, "character": offset}]:
                raise RuntimeError(definitions)
            result = await self.request("textDocument/completion", params)
            fields = [(item["label"], item.get("detail")) for item in result["items"]
                      if item.get("kind") == 5]  # CompletionItemKind.Field
            # The server caps the first page at 200 results. Also type the
            # full last name to exercise a lookup outside that page.
            count = min(args.wide_fields, 200)
            if len(fields) != count or (args.wide_fields > count and not result["isIncomplete"]):
                raise RuntimeError(f"expected {count} visible fields, got {len(fields)}")
            for i, field in enumerate(fields):
                if field != (f"v{i}", "Int" if method == "annotated" else str(i)):
                    raise RuntimeError(f"unexpected field at {i}: {field}")
            end = {"line": line, "character": column + len(f"v{last}")}
            result = await self.request("textDocument/completion", {**params, "position": end})
            item = result["items"][0]
            if f'{item["label"]}: {item.get("detail")}' != expected:
                raise RuntimeError(item)
        if method == "grid":
            # Every row writes `a` at column zero on its own line. The
            # completion detail retains every possible literal value.
            rows = line - 2
            definitions = await self.request("textDocument/definition", params)
            lines = [item["range"]["start"]["line"] for item in definitions]
            if lines != list(range(1, rows + 1)):
                raise RuntimeError(f"expected definitions on lines 1..{rows}, got {lines}")
            result = await self.request("textDocument/completion", params)
            fields = {item["label"]: item.get("detail") for item in result["items"]}
            if fields.get("a") != " | ".join(str(i) for i in range((rows + 15) // 16)):
                raise RuntimeError(fields)
        if method in ("hover", "packages"):
            for i in range(4):
                if method == "packages":
                    version = f"1.{9 + i}"
                    updated = text.replace('"1.0"', f'"{version}"')
                else:
                    updated = text.replace("sum(xs) * 2", f"sum(xs) * {3 + i}")
                self.send(method="textDocument/didChange", params={
                    "textDocument": {**document, "version": 2 + i},
                    "contentChanges": [{"text": updated}],
                })
                edits.append(await ask())
                await ask()
        return [first, statistics.median(hot)] + ([statistics.median(edits)] if edits else [])


async def run(binary, path, method, args):
    server = await asyncio.create_subprocess_exec(
        binary, "lsp", stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE
    )
    try:
        work = Client(server).measure(path, method, args)
        return await asyncio.wait_for(work, timeout=120)
    finally:
        if server.returncode is None:
            server.kill()
            await server.wait()


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binaries", type=Path, nargs="+")
    parser.add_argument("--functions", type=int, default=5000)
    fixture = parser.add_mutually_exclusive_group()
    fixture.add_argument("--diagnostics", type=int, metavar="FILES",
                         help="publish errors for scripts, separate modules and module members")
    fixture.add_argument("--references", type=int, metavar="USES",
                         help="request semantic tokens for repeated uses on one Unicode line")
    fixture.add_argument("--packages", type=int, metavar="PAIRS",
                         help="edit a package version and hover in its importer")
    parser.add_argument("--shared", action="store_true",
                        help="compute releases with a helper shared by all --packages")
    parser.add_argument("--open-all", action="store_true",
                        help="open every package and importer in the editor")
    fixture.add_argument("--grid", type=int, metavar="ROWS",
                        help="measure didOpen to field hover instead of function completion")
    fixture.add_argument("--wide-fields", type=int, metavar="COUNT",
                         help="measure didOpen to hover and verify wide record completions")
    parser.add_argument("--member", type=Path)
    parser.add_argument("--watched", action="store_true")
    parser.add_argument("--repeat", type=int, default=3)
    parser.add_argument("--queries", type=int, default=5)
    args = parser.parse_args()
    if (args.shared or args.open_all) and not args.packages:
        parser.error("--shared and --open-all require --packages")
    if any(n is not None and n < 1 for n in
           (args.functions, args.repeat, args.queries, args.grid, args.packages, args.wide_fields,
            args.diagnostics, args.references)):
        parser.error("counts must be positive")
    binaries = [path.resolve(strict=True) for path in args.binaries]
    with tempfile.TemporaryDirectory(dir="target") as directory:
        if args.diagnostics:
            cases = [(case, Path(directory).resolve()) for case in ("scripts", "modules", "members")]
        elif args.references:
            cases = [("references", Path(directory).resolve() / "refs.gcsls")]
        elif args.packages:
            cases = [("packages", packages(Path(directory).resolve(), args.packages, args.shared))]
        elif args.wide_fields:
            cases = list(wide_records(Path(directory).resolve(), args.wide_fields))
        elif args.grid:
            path = Path(directory).resolve() / "grid.gcsls"
            rows = ", ".join(f'{{ kind = "k{i % 16}"\na = {i // 16} }}' for i in range(args.grid))
            path.write_text(f"let xs = [{rows}]\nlet i: Int = 0\nxs[i].a")
            cases = [("grid", path)]
        else:
            path = Path(directory).resolve() / "completion.gcsl"
            (path.parent / "mod.gcsl").write_text("")
            path.write_text(
                "".join(f"fn f{i}(x: Int): Int {{ x + {i} }}\n" for i in range(args.functions))
                + "fn display(item: { name: String }): String { item.name }\n"
            )
            cases = [("completion", path)]
        if args.member:
            cases.append(("hover", args.member.resolve(strict=True)))
        for method, path in cases:
            elapsed = {binary: [] for binary in binaries}
            for i in range(args.repeat):
                for binary in (binaries if i % 2 == 0 else reversed(binaries)):
                    elapsed[binary].append(await run(binary, path, method, args))
            first = "didOpen to hover" if method in ("grid", "inferred", "annotated") else "first"
            columns = "all diagnostics" if method in ("scripts", "modules", "members") else (
                f"{first} / repeat" + (" / edit" if method in ("hover", "packages") else "")
            )
            print(method, f"median ms, {columns}")
            for binary, rows in elapsed.items():
                print(binary, *(round(statistics.median(v), 3) for v in zip(*rows)))


if __name__ == "__main__":
    asyncio.run(main())
