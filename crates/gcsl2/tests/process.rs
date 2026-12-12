//! Exercise process execution with fixed tools, no inherited environment,
//! and a per-test scratch directory for writable files.
#![cfg(unix)]

#[path = "support/system.rs"]
mod system;

use gcsl2::Bindings;

fn check(script: &str) {
    let tree = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let bindings = Bindings::system(vec![tree.path().to_str().unwrap().into()]);
    system::check(
        bindings,
        &format!(
            r#"
        import "env"
        import File, Dir from "fs"
        import "process"
        import "io"
        import Duration from "time"
        let root = Dir(env.args()[0])
        assert root.exists()
        {script}
    "#
        ),
    )
}

#[test]
fn exec_preserves_arguments_and_controls_each_child_environment() {
    check(
        r#"
        let cmd = ["/bin/echo", "a b", "$HOME", "*.txt"]
        let result = root.exec(cmd, output = "capture", inheritEnv = false)
        assert result.status == 0
        assert result.dir == root
        assert result.stdout == "a b $HOME *.txt\n"
        assert result.stderr == ""
        let built = root.shell("printf '%s' \"$GREETING\" > greeting", env = { GREETING = "hello" }, inheritEnv = false)
        assert built.dir.file("greeting").read() == "hello"
        let cmd2 = process.exec(["/bin/echo", "ok"], output = "capture", inheritEnv = false)
        assert cmd2.dir == Dir.current()
        assert cmd2.stdout == "ok\n"
        assert process.find("sh") is File
        assert process.find("gcsl2-not-a-real-program") == none
    "#,
    )
}

#[test]
fn checked_and_unchecked_failures_keep_the_commands_result() {
    check(
        r#"
        let command = ["/bin/sh", "-c", "printf out; printf err >&2; exit 7"]
        let result = root.exec(command, check = false, output = "capture", inheritEnv = false)
        assert result.status == 7
        assert result.stdout == "out"
        assert result.stderr == "err"
        let failed = try root.exec(command, output = "capture", inheritEnv = false)
        assert failed is Error::ExecFailed
        assert failed.status == 7
        assert failed == Error::ExecFailed{
            command = command; status = 7; stdout = "out"; stderr = "err"
        }
        assert (try root.exec([], inheritEnv = false)) is Error::InvalidArgument
        assert (try root.exec(["./absent"], inheritEnv = false)) is Error::CommandNotFound
    "#,
    )
}

#[test]
fn large_stdin_and_both_outputs_do_not_deadlock_or_split_unicode() {
    check(
        r#"
        let text = "aa🌷".repeat(50000)
        let output = root.shell("cat; printf err >&2", stdin = text, output = "capture", inheritEnv = false)
        assert output.stdout == text
        assert output.stderr == "err"
        let invalid = try root.shell("printf '\\377'", output = "capture", inheritEnv = false)
        assert invalid is Error::NotText
        assert invalid.position == 0
    "#,
    )
}

#[test]
fn reader_and_writer_replacements_are_ordered_and_redirect_without_capturing() {
    check(
        r#"
        type Greeting = distinct String
        impl io.Reader for Greeting {
            fn read() -> String { this }
            fn readLine() -> String? { this }
        }
        type Log = { dest: File }
        impl io.Writer for Log {
            fn write(text: String) -> {} { this.dest.append(text) }
        }
        let out = root.file("out")
        let err = root.file("err")
        let errors = err.open(mode = "write")
        let result = root.shell("cat; printf err >&2", stdin = Greeting{ "ok" }, stdout = Log{dest = out}, stderr = errors, output = "capture", inheritEnv = false)
        errors.close()
        assert out.read() == "ok"
        assert err.read() == "err"
        assert result.stdout == ""
        assert result.stderr == ""
        let failure = try root.shell("printf test", stdout = errors, inheritEnv = false)
        assert failure is Error::Io
    "#,
    )
}

#[test]
fn timeouts_cover_pipes_and_children_that_close_them_early() {
    check(
        r#"
        let delay = Duration.milliseconds(20)
        for script in ["sleep 2", "exec 1>&- 2>&-; sleep 2"] {
            let failed = try root.shell(script, timeout = delay, output = "capture", inheritEnv = false)
            assert failed is Error::Timeout
            assert failed.after == delay
            assert failed == Error::Timeout{ command = ["/bin/sh", "-c", script]; after = delay }
        }
    "#,
    )
}

#[test]
fn run_treats_a_bare_file_name_as_relative_to_the_given_directory() {
    check(
        r##"
        import "posix"
        let tool = root.file("example")
        tool.write("#!/bin/sh\nprintf '%s' \"$1\"")
        tool.setMode(0o700)
        let result = File("example").run(arguments = ["hello world"], `in` = root, output = "capture", inheritEnv = false)
        assert result.stdout == "hello world"
        assert result.dir == root
    "##,
    )
}
