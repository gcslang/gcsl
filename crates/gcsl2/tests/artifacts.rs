//! Immutable command inputs and the ordered boundary with the script's disk.
#[path = "support/system.rs"]
mod system;

use gcsl2::Bindings;

fn check(script: &str) {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = root.path().join("test").to_str().unwrap().to_owned();
    system::check(
        Bindings::system(vec![path]),
        &format!(
            r#"
        import "artifact" as art
        import File from "fs"
        import "env"
        import "io"
        let path = env.args()[0]
        let disk = File(path)
        assert disk.exists() == false
        {script}
    "#
        ),
    );
}

#[test]
fn nested_layouts_are_immutable_and_check_collisions() {
    check(
        r#"
        let a = art.textFile("a")
        let b = art.textFile("b")
        let left = art.dir({ bin = { tool = a }; text = b })
        let right = art.dir({ bin = art.dir({ extra = b; tool = art.textFile("a") }) })
        let both = left.merge(right)
        assert both.members() == ["bin/extra", "bin/tool", "text"]
        assert both.member("bin/tool").read() == "a"
        assert both.remove("bin").members() == ["text"]
        assert left.members() == ["bin/tool", "text"]
        let changed = left.put("bin/tool", b)
        assert (try left.merge(changed)) is Error::MergeConflict
        assert left.merge(changed, overwrite = true).member("bin/tool").read() == "b"
        assert (try both.put("bin", b)) is Error::Io
        assert (try both.remove("../text")) is Error::Io
        assert (try art.dir({ ["./x"] = a })) is Error::Io
        assert (try art.dir({ x = { y = a }; ["x/y"] = b })) is Error::Io
        let unused = art.action("lazy", "missing-tool", [], {}).member("x")
        assert both.put("unused", unused).remove("unused").members() == both.members()
        let replaced = art.dir({ x = unused }).merge(art.dir({ x = a }), overwrite = true)
        assert replaced.member("x").read() == "a"
    "#,
    );
}

#[test]
fn directory_save_preflights_conflicts_and_preserves_unrelated_edits() {
    check(
        r#"
        let first = art.textFile("first")
        let new = art.textFile("new")
        let original = art.dir({ a = first; b = first; sub = { c = first } }).save(path)
        let other = File("{path}/sub/c")
        let b = File("{path}/b")
        let extra = File("{path}/extra")
        other.write("external")
        extra.write("added")
        b.write("changed")
        let draft = original.put("a", new).remove("b")
        assert (try draft.save()) is Error::SaveConflict
        assert File("{path}/a").read() == "first"
        let saved = draft.save(force = true)
        assert b.exists() == false
        assert saved.member("a").read() == "new"
        assert saved.member("sub/c").read() == "external"
        assert saved.member("extra").read() == "added"
        let updated = saved.put("sub/c", new).save()
        assert other.read() == "new"
        assert (try saved.remove("sub").save()) is Error::SaveConflict
        assert original.member("sub/c").read() == "first"
        let copy = art.snapshotDir(path)
        let addition = File("{path}/later")
        addition.write("outside")
        assert (try copy.save(mirror = true)) is Error::SaveConflict
        assert copy.save(force = true, mirror = true).members() == updated.members()
        assert addition.exists() == false
    "#,
    );
}

#[test]
#[cfg(unix)]
fn directory_saves_do_not_traverse_links_even_under_force() {
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = root.path().join("dir");
    std::fs::create_dir(&path).unwrap();
    std::os::unix::fs::symlink(root.path(), path.join("link")).unwrap();
    system::check(
        Bindings::system(vec![path.to_str().unwrap().into()]),
        r#"
        import "artifact" as art
        import "env"
        import "io"
        let path = env.args()[0]
        let value = art.dir({ x = art.textFile("new") })
        assert (try art.snapshotDir(path)) is Error::Io
        assert (try value.save(path, force = true, mirror = true)) is Error::Io
        assert (try value.save("{path}/link/", force = true)) is Error::Io
        assert (try value.save("{path}/link/sub", force = true)) is Error::Io
    "#,
    );
    assert!(!root.path().join("x").exists());
    assert!(!root.path().join("sub").exists());
}

#[test]
fn directory_saves_preflight_structural_changes_and_failed_producers() {
    check(
        r#"
        let a = art.textFile("a")
        let b = art.textFile("b")
        let base = art.dir({ a = a; sub = { b = b } }).save(path)
        let draft = base.put("a", b)
        let lazy = art.action("bad", "missing-tool", [], {}).member("x")
        assert (try draft.put("z", lazy).save()) is Error::Io
        assert (try draft.remove("sub").put("sub", b).save(force = true)) is Error::SaveConflict
        assert File("{path}/a").read() == "a"
        assert File("{path}/sub/b").read() == "b"
        File("{path}/sub/b").remove()
        assert (try draft.put("sub/b", a).save()) is Error::SaveConflict
        assert draft.save().members() == ["a"]
    "#,
    );
}

#[test]
#[cfg(unix)]
fn binary_merges_compare_executability_and_keep_the_left_origin() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    for (name, mode) in [("left", 0o600), ("right", 0o644), ("exe", 0o755)] {
        let path = root.path().join(name);
        std::fs::write(&path, [0xff]).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    system::check(
        Bindings::system(vec![root.path().to_str().unwrap().into()]),
        r#"
        import "artifact" as art
        import "env"
        let path = env.args()[0]
        let a = art.dir({ x = art.snapshot("{path}/left") })
        let b = art.dir({ x = art.snapshot("{path}/right") })
        let exe = art.dir({ x = art.snapshot("{path}/exe") })
        assert (try a.merge(exe)) is Error::MergeConflict
        assert a.merge(b).member("x").write("saved").save().read() == "saved"
    "#,
    );
    assert_eq!(std::fs::read(root.path().join("left")).unwrap(), b"saved");
    assert_eq!(std::fs::read(root.path().join("right")).unwrap(), [0xff]);
}

#[test]
fn editing_rebases_only_the_returned_snapshot() {
    check(
        r#"
        disk.write("old")
        let original = art.snapshot(path)
        let draft = original.write("first")
        assert original.read() == "old"
        assert disk.read() == "old"
        let mut current = draft.save()
        assert current.read() == "first"
        assert (try original.write("stale").save()) is Error::SaveConflict
        assert disk.read() == "first"
        current := current.write("second").save()
        assert disk.read() == "second"
        assert draft.read() == "first"
        disk.write("external")
        assert (try current.write("third").save()) is Error::SaveConflict
        assert disk.read() == "external"
        current := current.write("third").save(force = true)
        assert disk.read() == "third"
        disk.remove()
        assert (try current.save()) is Error::SaveConflict
        assert disk.exists() == false
    "#,
    );
}

#[test]
fn new_files_require_a_destination_and_do_not_overwrite_by_default() {
    check(
        r#"
        let value = art.textFile("new")
        assert (try value.save()) is Error::Io
        let saved = value.save(path)
        assert (try value.save(path)) is Error::SaveConflict
        assert saved.read() == "new"
        disk.write("other")
        assert art.snapshot(path).read() == "other"
        assert saved.read() == "new"
        let lazy = art.action("never needed", "missing-tool", [], {}).member("x")
        assert lazy.write("replacement").read() == "replacement"
        assert (try lazy.save(path, force = true)) is Error::Io
        assert disk.read() == "other"
    "#,
    );
}

#[test]
fn system_operations_are_not_available_to_stream_only_hosts() {
    let mut sources = gcsl2::SourceMap::new();
    let outcome = gcsl2::run(
        &mut sources,
        "test.gcsls",
        r#"import "artifact" as a; a.snapshot("absent")"#,
    );
    assert!(
        outcome
            .diagnostics
            .iter()
            .any(|d| d.message.contains("no host performs `artifact:snapshot`")),
        "{:?}",
        outcome.diagnostics
    );
}

#[test]
#[cfg(target_os = "linux")]
#[ignore = "needs Bubblewrap and /usr/bin/sh"]
fn action_inputs_are_frozen_and_outputs_are_explicit() {
    check(
        r#"
        disk.write("first\n")
        let src = art.snapshot(path)
        let tree = art.action("copy", "sh", ["-ec", "test ! -e test; read v < src; echo $v > /out/z; echo other > /out/a"], {src = src})
        disk.write("second\n")
        assert tree.members() == ["a", "z"]
        assert tree.member("z").read() == "first\n"
        assert (try tree.member("missing").read()) is Error::Io
        let next = art.action("next", "sh", ["-ec", "read v < x; echo $v > /out/y"], {x = tree.member("z")})
        assert next.member("y").read() == "first\n"
        assert (try art.action("bad", "sh", ["-ec", "exit 0"], {["../outside"] = src}).members()) is Error::Io
    "#,
    );
}
