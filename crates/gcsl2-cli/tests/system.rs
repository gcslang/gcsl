//! The command opts in to host access. Supply a controlled environment.
use std::io::Write;
use std::process::{Command, Stdio};

#[cfg(unix)]
#[test]
fn temporary_directories_are_owned_by_the_caller() {
    let temp = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let output = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args([
            "run",
            "-e",
            r#"
            import Dir from "fs"
            import "io"
            let work = Dir.makeTemp(prefix = "gcsl2-test-")
            assert work.exists()
            assert work.name().startsWith("gcsl2-test-")
            work.remove()
            assert not work.exists()
            assert (try Dir.makeTemp(prefix = "../")) is Error::Io
            true
        "#,
        ])
        .env_clear()
        .env("TMPDIR", temp)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"true\n");
}

#[cfg(unix)]
#[test]
fn command_output_can_be_displayed_captured_or_both() {
    for (mode, show, capture) in [
        ("both", true, true),
        ("capture", false, true),
        ("show", true, false),
    ] {
        let source = format!(
            r#"
            import "process"
            let result = process.shell("printf out; printf err >&2", output = "{mode}")
            assert result.stdout == "{out}"
            assert result.stderr == "{err}"
            {{}}
        "#,
            out = if capture { "out" } else { "" },
            err = if capture { "err" } else { "" }
        );
        let output = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .args(["run", "-e", &source])
            .env_clear()
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, if show { "out" } else { "" }.as_bytes());
        assert_eq!(output.stderr, if show { "err" } else { "" }.as_bytes());
    }
}

#[test]
fn the_command_can_construct_a_core_prelude_argument_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args([
            "run",
            "-e",
            "import \"process\"\n(try process.exec([])) is Error::InvalidArgument",
        ])
        .env_clear()
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"true\n");
}

#[test]
fn a_script_sees_its_own_arguments_and_environment() {
    for arguments in [
        &["first arg", "--second"][..],
        &["--", "first arg", "--second"][..],
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .args(["run", "-"])
            .args(arguments)
            .env_clear()
            .env("GCSL2_TEST", "value")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(
                br#"
            import "env"
            assert env.get("GCSL2_TEST") == "value"
            assert env.get("MISSING") == none
            assert env.all()["GCSL2_TEST"] == "value"
            assert env.platform().arch != ""
            assert env.platform().os != ""
            assert env.args() == ["first arg", "--second"]
            true
        "#,
            )
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"true\n");
    }
}

#[test]
fn expressions_can_read_standard_input() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(["run", "-e", "import \"io\"\nio.stdin.readLine()"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"hello\nworld\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"\"hello\"\n");
}
