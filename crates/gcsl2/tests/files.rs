//! Each test owns an isolated directory beneath Cargo's scratch root.
#[path = "support/system.rs"]
mod system;

use gcsl2::{Bindings, Load, MemoryHost, Options, Program, Sequential, SourceMap, Stop, Want};
use std::sync::Arc;

fn check(script: &str) {
    let tree = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let bindings = Bindings::system(vec![tree.path().to_str().unwrap().into()]);
    system::check(
        bindings,
        &format!(
            "import File, Dir from \"fs\"\nimport \"env\"\nimport \"io\"\nlet root = Dir(env.args()[0])\n{script}"
        ),
    );
}

#[test]
fn names_work_without_system_access() {
    for host in [Bindings::standard(), Bindings::nothing()] {
        system::check(
            host,
            r#"
            import File, Dir from "fs"
            import Path from "path"
            let src = File(Path("lib/alpha.gcsl"))
            assert src.name() == "alpha.gcsl"
            assert src.parent() == Dir("lib")
            assert File("readme").parent() == Dir(".")
            assert src.extension() == "gcsl"
            assert src.stem() == "alpha"
            assert Dir("/").parent() == none
            assert Dir("/lib").parent() == Dir("/")
            assert Dir("lib").file(src.name()).path() == src.path()
            assert (try Dir(".").dir("/etc")) is Error::InvalidArgument
        "#,
        );
    }
}

#[test]
fn missing_operations_fail_directly_or_when_a_wrapper_runs() {
    for (expr, name) in [
        ("File(\"a\").exists()", "fs:File.exists"),
        ("Dir.current()", "fs:currentDirectory"),
    ] {
        let source = format!("import File, Dir from \"fs\"\n{expr}");
        let outcome = gcsl2::run(&mut SourceMap::new(), "test.gcsls", &source);
        assert!(
            outcome
                .diagnostics
                .iter()
                .any(|d| d.message == format!("no host performs `{name}`")),
            "{:?}",
            outcome.diagnostics
        );
        let mut bindings = Bindings::standard();
        bindings.defer_all();
        let loaded = Program::load_text(
            Load {
                files: Arc::new(MemoryHost::new()),
                options: Options::new(),
                module_name: None,
                jobs: &Sequential,
                bindings,
            },
            "test.gcsls",
            &source,
        );
        assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
        let p = loaded.program.unwrap();
        let Stop::Waiting(demands) = p.request(Want::Complete(p.root())).run() else {
            panic!("expected deferred {name}")
        };
        assert_eq!(demands.len(), 1);
        assert_eq!(&*demands[0].deferred_call().unwrap().operation().name, name);
    }
}

#[test]
fn file_hashes_match_the_bytes_across_multiple_reads() {
    check(
        r#"
        let f = root.file("payload")
        let contents = "abcd".repeat(20000)
        f.write(contents)
        assert f.hash() == contents.hash()
        assert f.hash("sha512") == contents.hash("sha512")
        assert f.hash("blake3") == contents.hash("blake3")
        assert f.hash("sha1") == contents.hash("sha1")
        assert f.hash("md5") == contents.hash("md5")
    "#,
    );
}

#[test]
fn ordered_reads_finish_before_defer_and_captured_handles_close() {
    check(
        r#"
        let f = root.file("payload")
        f.write("first\nsecond\n")
        fn open(file: File) -> { first: String?; later: () -> String? } {
            let h = file.open()
            defer h.close()
            { first = h.readLine(); later = () => h.readLine() }
        }
        let result = open(f)
        assert result.first == "first"
        assert (try result.later()) is Error::Io
    "#,
    );
}

#[test]
fn reads_writes_and_directory_listing_are_live() {
    check(
        r#"
        let out = root.dir("build")
        let a = out.file("a")
        let b = out.file("b")
        assert not a.exists()
        assert (try a.read()) is Error::NotFound
        assert (try a.write("x", createParents = false)) is Error::Io
        a.write("abc")
        assert out.exists()
        assert a.exists()
        assert a.read() == "abc"
        assert a.modified().unix() > 0
        assert a.hash() == "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        a.append("\r\nx\n")
        assert a.size() == 7
        assert a.lines() == ["abc", "x"]
        out.create()
        let child = out.dir("aa")
        child.create()
        b.write("b")
        assert out.entries() == [a, child, b]
        assert (try out.remove()) is Error::NotEmpty
        assert (try File(out.path()).write("oops")) is Error::WrongKind
        assert (try Dir(a.path()).create()) is Error::WrongKind
        a.remove()
        assert (try a.remove()) is Error::NotFound
        a.remove(missingOk = true)
        out.remove(recursive = true)
        assert not b.exists()
        out.remove(missingOk = true)
    "#,
    );
}

#[test]
fn binary_files_and_handles_preserve_non_text_data() {
    check(
        r#"
        let file = root.dir("out").file("blob")
        let payload = Bytes.of([255, 0, 97, 10, 128])
        assert (try file.readBytes()) is Error::NotFound
        assert (try file.writeBytes(payload, createParents = false)) is Error::Io
        file.writeBytes(payload)
        assert file.readBytes() == payload
        assert (try file.read()) is Error::NotText
        let input = file.open()
        assert input.readBytes(2).hex() == "ff00"
        assert input.readLine() == "a"
        assert input.readBytes(5).hex() == "80"
        assert input.readBytes(1).isEmpty()
        input.close()
        let output = file.open("append")
        output.writeBytes(payload)
        output.write("ok")
        output.close()
        assert file.readBytes() == payload + payload + "ok".toBytes()
        file.writeBytes(Bytes.of([]), createParents = false)
        assert file.size() == 0
        assert (try File(root.path()).writeBytes(payload)) is Error::WrongKind
    "#,
    );
}

#[test]
fn directory_globs_are_relative_sorted_and_respect_separators() {
    check(
        r#"
        let tree = root.dir("tree[1]")
        let source = tree.dir("src")
        let nested = source.dir("nested")
        let files = [tree.file("b.rs"), tree.file("a.rs"), source.file("β.rs"), nested.file("demo.rs")]
        for file in files { file.write("test") }
        let note = tree.file("z.txt")
        note.write("note")
        assert tree.files() == [files[1], files[0], note]
        assert tree.files("[ab].rs") == [files[1], files[0]]
        assert tree.files("*/?.rs") == [files[2]]
        assert tree.files("**/*.rs") == [files[1], files[0], files[3], files[2]]
        assert tree.files("src/*.rs") == [files[2]]
        assert tree.files("missing/**") == []
        assert tree.dirs() == [source]
        assert tree.dirs("**") == [source, nested]
        assert tree.dirs("**/nested") == [nested]
        assert (try tree.files("[")) is Error::Io
        assert (try tree.dir("missing").dirs()) is Error::NotFound
    "#,
    )
}

#[cfg(unix)]
#[test]
fn recursive_globs_do_not_follow_directory_links() {
    let tree = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    std::os::unix::fs::symlink(".", tree.path().join("loop")).unwrap();
    let bindings = Bindings::system(vec![tree.path().to_str().unwrap().into()]);
    system::check(
        bindings,
        r#"
        import Dir from "fs"
        import "env"
        let root = Dir(env.args()[0])
        root.file("ok.txt").write("yes")
        assert root.files("**/*.txt") == [root.file("ok.txt")]
        assert root.dirs("**") == []
    "#,
    )
}

#[test]
fn file_handles_share_cursors_and_writers() {
    check(
        r#"
        let file = root.file("notes")
        let log = file.open(mode = "write")
        print("a", to = log)
        log.close()
        let more = file.open(mode = "append")
        more.write("b\nc")
        more.close()
        let input = file.open()
        let second = file.open()
        assert input != second
        assert input.lines().take(1) == ["a"]
        assert input.read() == "b\nc"
        assert second.readLine() == "a"
        input.close()
        second.close()
    "#,
    )
}

#[cfg(unix)]
#[test]
fn posix_descriptors_are_live_handles_registered_by_this_host() {
    check(
        r#"
        import "posix"
        assert posix.handle(1) == io.stdout
        assert io.stderr.descriptor() == 2
        assert (try posix.handle(-1)) is Error::InvalidArgument
        let file = root.file("mode")
        file.write("hello")
        file.setMode(0o750)
        assert file.mode() == 0o750
        let input = file.open()
        let number = input.descriptor()
        assert posix.handle(number).read() == "hello"
        input.close()
        assert (try posix.handle(number)) is Error::InvalidArgument
    "#,
    )
}

#[test]
fn copies_and_moves_require_explicit_overwrite_and_reject_self_recursion() {
    check(
        r#"
        let folder = root.dir("folder")
        let file = root.file("test")
        folder.create()
        file.write("one")
        let copy = file.copyTo(folder)
        assert copy == folder.file("test")
        assert copy.read() == "one"
        file.write("two")
        assert (try file.copyTo(copy)) is Error::AlreadyExists
        assert (try file.moveTo(copy)) is Error::AlreadyExists
        assert copy.read() == "one"
        assert file.moveTo(copy, overwrite = true).read() == "two"
        assert not file.exists()
        assert (try folder.copyTo(folder.dir("child"))) is Error::Io
        let next = folder.copyTo(root.dir("next"))
        assert next.file("test").read() == "two"
        assert (try folder.moveTo(next)) is Error::AlreadyExists
        let last = next.moveTo(root.dir("last"))
        assert last.exists()
        assert not next.exists()
    "#,
    )
}
