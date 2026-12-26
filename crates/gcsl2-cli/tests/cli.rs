//! Running the `gcsl2` command.

use std::io::Write;
use std::process::{Command, Output, Stdio};

fn gcsl2(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(args)
        .env_remove("NO_COLOR")
        .output()
        .expect("gcsl2 runs")
}

fn stdout(output: &Output) -> &str {
    std::str::from_utf8(&output.stdout).unwrap()
}

fn stderr(output: &Output) -> &str {
    std::str::from_utf8(&output.stderr).unwrap()
}

#[test]
fn run_prints_the_value() {
    let output = gcsl2(&["run", "-e", "1 + 2 * 3"]);
    assert!(output.status.success());
    assert_eq!(stdout(&output), "7\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn run_keeps_the_builtin_forms_and_the_quotes_on_debug_strings() {
    let source = r#"type Version = distinct String
{ version = Version{ "1" }; notes = [1, "one", none] }"#;
    let output = gcsl2(&["run", "-e", source]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "{ version = Version{ \"1\" }; notes = [1, \"one\", none] }\n"
    );

    let source = r#"import "inspect"
type Version = distinct String
impl Debug for Version { fn debugString(): String { "custom" } }
let v = Version{ "1" }
[v, v.debugString(), inspect.raw(v)]"#;
    let output = gcsl2(&["run", "-e", source]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "[custom, \"custom\", \"Version{{ \\\"1\\\" }}\"]\n"
    );
}

#[test]
fn run_formats_shared_results_once_after_the_main_line() {
    let source = r#"type Version = distinct String
impl ToString for Version { fn toString(): String { "ignored" } }
impl Debug for Version { fn debugString(): String { debug("v{(this: String)}", label = "render") } }
let common = { version = Version{ "1" } }
eprint("before")
[common, common, { version = Version{ "2" } }]"#;
    let output = gcsl2(&["run", "-e", source]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        "[{ version = v1 }, { version = v1 }, { version = v2 }]\n"
    );
    assert_eq!(stderr(&output), "before\nrender: \"v2\"\nrender: \"v1\"\n");
}

#[test]
fn run_uses_debug_from_an_imported_module_and_preserves_its_globals() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("run_imported_debug");
    write_tree(
        &dir,
        &[
            ("mod.gcsl", ""),
            (
                "lib/version.gcsl",
                r#"type Version = distinct String
let prefix = "version "
impl Debug for Version { fn debugString(): String { "{prefix}{this}" } }
fn release(): Version { Version{ "2" } }"#,
            ),
            ("main.gcsls", "import release from lib\nrelease()"),
        ],
    );
    let output = gcsl2(&["run", dir.join("main.gcsls").to_str().unwrap()]);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "version 2\n");
}

#[test]
fn run_suppresses_only_an_actual_empty_object() {
    let source = r#"type Shape = enum {}
type Shape::Dot = {}
impl Debug for Shape::Dot { fn debugString(): String { "{{}}" } }
"#;
    for (expr, expected) in [("Shape::Dot{}", "{}\n"), ("{}", "")] {
        let output = gcsl2(&["run", "-e", &format!("{source}{expr}")]);
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(stdout(&output), expected);
    }
}

#[test]
fn run_completes_the_value_before_reporting_a_formatter_failure() {
    let source = r#"type Version = distinct String
impl Debug for Version { fn debugString(): String { abort "bad rendering" } }
fn bad(n: Int): Int { [1][n] }
print("before")
"#;
    for (expr, expected) in [
        (
            r#"[Version{ "1" }, bad(2)]"#,
            "error: this index is out of range",
        ),
        (r#"Version{ "1" }"#, "error: bad rendering"),
    ] {
        let output = gcsl2(&["run", "--color=never", "-e", &format!("{source}{expr}")]);
        assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
        assert_eq!(stdout(&output), "before\n");
        assert!(stderr(&output).contains(expected), "{}", stderr(&output));
    }
}

#[test]
fn run_hides_library_locations_unless_requested() {
    let source = r#"let read = Int.parse
read("zz")"#;
    let output = gcsl2(&["run", "--color=never", "-e", source]);
    let hidden = stderr(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(hidden.contains("<program>:2:1"), "{hidden}");
    assert!(hidden.contains("`Int.parse` threw this"), "{hidden}");
    assert!(!hidden.contains("<prelude>"), "{hidden}");
    let output = gcsl2(&["run", "--color=never", "--library-trace", "-e", source]);
    let full = stderr(&output);
    assert_eq!(output.status.code(), Some(1));
    assert!(full.contains("<prelude>"), "{full}");
    assert!(full.contains("<program>:2:1"), "{full}");
}

#[test]
fn run_prints_before_a_failure_on_the_process_streams() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("run_prints_before_failure");
    write_tree(
        &dir,
        &[(
            "script.gcsls",
            r#"print("first", end = " ")
eprint("second")
fn fail() -> {} { throw "stopped" }
fail()
print("unreachable")
"#,
        )],
    );
    let path = dir.join("combined");
    let stream = std::fs::File::create(&path).unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .arg("run")
        .arg("--color=never")
        .arg(dir.join("script.gcsls"))
        .stdout(stream.try_clone().unwrap())
        .stderr(stream)
        .status()
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(status.code(), Some(1));
    assert!(text.starts_with("first second\nerror:"), "{text}");
    assert!(text.contains("stopped"), "{text}");
    assert!(!text.contains("unreachable"), "{text}");
}

#[test]
fn run_reports_an_ordered_abort_and_keeps_earlier_output() {
    let output = gcsl2(&[
        "run",
        "--color=never",
        "-e",
        r#"print("before")
try {
    eprint("inside")
    abort "cannot continue"
} catch eprint("caught")
print("after")"#,
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(stdout(&output), "before\n");
    let text = stderr(&output);
    let inside = text.find("inside\n").expect("the step before abort ran");
    let abort = text
        .find("error: cannot continue")
        .expect("the abort is shown");
    assert!(inside < abort, "{text}");
    assert!(text.contains("this aborted the evaluation"), "{text}");
    assert!(!text.lines().any(|line| line == "caught"), "{text}");
}

#[test]
fn run_binds_print_in_eval_and_on_standard_input() {
    let text = "print(\"stream\")\n21\n";
    let eval = gcsl2(&["run", "-e", text]);
    let mut child = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(["run", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    let input = child.wait_with_output().unwrap();
    for output in [eval, input] {
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(stdout(&output), "stream\n21\n");
        assert!(output.stderr.is_empty());
    }
}

#[test]
fn run_reports_an_unbound_operation_before_running_the_program() {
    let output = gcsl2(&[
        "run",
        "--color=never",
        "-e",
        "extern fn custom() -> {}\nprint(\"would print\")\ncustom()",
    ]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let text = stderr(&output);
    assert!(text.contains("no host performs `:custom`"), "{text}");
    assert!(text.contains("<program>:3:1"), "{text}");
}

#[test]
fn run_prints_a_string_in_quotes() {
    let output = gcsl2(&["run", "-e", r#""say \"hi\"""#]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), "\"say \\\"hi\\\"\"\n");
}

#[test]
fn a_program_can_start_with_a_minus() {
    let output = gcsl2(&["run", "-e", "-7 // 2"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), "-4\n");
}

#[test]
fn run_runs_a_file() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("run_runs_a_file");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("config.gcsl");
    std::fs::write(&path, "name = 1\nversion = name + 1\n").unwrap();
    let output = gcsl2(&["run", path.to_str().unwrap()]);
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), "{ name = 1; version = 2 }\n");
}

/// Writes `files`, each a path below `dir` and its text, making the
/// directories they are in.
fn write_tree(dir: &std::path::Path, files: &[(&str, &str)]) {
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
}

#[test]
fn run_runs_a_file_in_its_module() {
    let dir =
        std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("run_runs_a_file_in_its_module");
    write_tree(
        &dir,
        &[
            ("proj/mod.gcsl", "version = \"1.3\"\n"),
            (
                "proj/libs/helpers/label.gcsl",
                "fn label(name: String): String { \"{name}-{version}\" }\n",
            ),
            (
                "proj/pkgs/zlib/build.gcsl",
                "import label from libs/helpers\nlabel(\"zlib\")\n",
            ),
            (
                "proj/tool.gcsls",
                "import libs/helpers\nhelpers.label(\"tool\")\n",
            ),
            (
                "libraries/github.com/gcslib/ppk/mod.gcsl",
                "fn pack(): Int { 7 }\n",
            ),
            (
                "proj/uses.gcsls",
                "import pack from \"github.com/gcslib/ppk\"\npack()\n",
            ),
        ],
    );
    let run = |path: &str| {
        Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .args(["run", "--color", "never", path])
            .current_dir(dir.join("proj"))
            .env("GCSL_LIBRARIES", dir.join("libraries"))
            .output()
            .expect("gcsl2 runs")
    };
    let build = run("pkgs/zlib/build.gcsl");
    let tool = run("tool.gcsls");
    let uses = run("uses.gcsls");
    // From inside the module, as from above it.
    let inside = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(["run", "build.gcsl"])
        .current_dir(dir.join("proj/pkgs/zlib"))
        .output()
        .expect("gcsl2 runs");
    std::fs::remove_dir_all(&dir).unwrap();
    for output in [&build, &tool, &uses, &inside] {
        assert!(output.status.success(), "{}", stderr(output));
    }
    assert_eq!(stdout(&build), "\"zlib-1.3\"\n");
    assert_eq!(stdout(&tool), "\"tool-1.3\"\n");
    assert_eq!(stdout(&uses), "7\n");
    assert_eq!(stdout(&inside), "\"zlib-1.3\"\n");
}

#[test]
fn run_imports_a_directory_inside_a_library() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    write_tree(
        dir,
        &[
            ("mod.gcsl", ""),
            (".gcsl/libraries/github.com/ada/words/mod.gcsl", ""),
            (
                ".gcsl/libraries/github.com/ada/words/plurals/plurals.gcsl",
                "fn plural(word: String): String { word + \"s\" }\n",
            ),
            (
                "main.gcsls",
                "import \"github.com/ada/words/plurals\"\nplurals.plural(\"cat\")\n",
            ),
        ],
    );
    let output = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(["run", "--color", "never", "main.gcsls"])
        .current_dir(dir)
        .env_remove("GCSL_LIBRARIES")
        .output()
        .expect("gcsl2 runs");
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "\"cats\"\n");
}

#[test]
fn diagnostics_name_the_file_they_are_in() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("diagnostics_name_the_file_they_are_in");
    write_tree(&dir, &[("mod.gcsl", "x = 1\n"), ("other.gcsl", "x = 2\n")]);
    let output = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(["run", "--color", "never", "mod.gcsl"])
        .current_dir(&dir)
        .output()
        .expect("gcsl2 runs");
    std::fs::remove_dir_all(&dir).unwrap();
    assert_eq!(output.status.code(), Some(1));
    let stderr = stderr(&output);
    assert!(stderr.contains("other.gcsl:1:1"), "{stderr}");
    assert!(stderr.contains("mod.gcsl:1:1"), "{stderr}");
}

#[test]
#[cfg(unix)]
fn check_follows_linked_files_and_directories_and_reports_broken_links() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let project = dir.join("project");
    let library = dir.join("source");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&library).unwrap();
    std::fs::write(
        project.join("mod.gcsl"),
        "import dep\nvalue = dep.n + local\n",
    )
    .unwrap();
    std::fs::write(library.join("api.gcsl"), "n = 3").unwrap();
    std::fs::write(dir.join("sibling.gcsl"), "local = 1").unwrap();
    symlink(&library, project.join("dep")).unwrap();
    symlink(dir.join("sibling.gcsl"), project.join("extra.gcsl")).unwrap();
    symlink("/dev/null", project.join("empty.gcsl")).unwrap();
    let check = || {
        Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .current_dir(&project)
            .args(["check", "--color", "never", "."])
            .output()
            .unwrap()
    };
    let output = check();
    assert!(output.status.success(), "{}", stderr(&output));
    symlink("missing", project.join("broken")).unwrap();
    let output = check();
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("cannot check"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn check_checks_the_whole_module_without_running_it() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    write_tree(
        dir,
        &[
            ("mod.gcsl", "number = 1\n"),
            ("other/uses.gcsl", "value = number + 1\n"),
            ("runtime.gcsl", "failure = 1 // 0\n"),
        ],
    );
    let run = |path| {
        Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .args(["check", "--color", "never", path])
            .current_dir(dir)
            .output()
            .unwrap()
    };
    let output = run(".");
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(output.stdout.is_empty());
    std::fs::write(dir.join("mod.gcsl"), "number = \"one\"\n").unwrap();
    let output = run("runtime.gcsl");
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(stderr(&output).contains("other/uses.gcsl:1:"), "{output:?}");
}

#[test]
fn the_current_directory_is_named_in_messages() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    write_tree(
        dir,
        &[
            ("plain/notes.txt", ""),
            ("proj/mod.gcsl", "import nowhere/thing\nvalue = thing\n"),
        ],
    );
    let check = |folder: &str| {
        Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .args(["check", "--color", "never", "."])
            .current_dir(dir.join(folder))
            .output()
            .unwrap()
    };
    let outside = check("plain");
    assert_eq!(outside.status.code(), Some(1));
    assert_eq!(
        stderr(&outside),
        "error: cannot check `.`: `.` is in no module\n"
    );
    let inside = check("proj");
    assert_eq!(inside.status.code(), Some(1));
    assert!(
        stderr(&inside).contains("an unquoted path starts at the top of the module, `.`"),
        "{}",
        stderr(&inside)
    );
}

#[test]
fn check_checks_standalone_files_in_their_own_scope() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    write_tree(
        dir,
        &[
            ("project/mod.gcsl", "module_only = 1\n"),
            ("project/lib/defs.gcsl", "count = 3\n"),
            ("project/other/bad.gcsl", "bad = \"text\" + 1\n"),
            ("project/tool.gcsls", "import count from lib\ncount // 0\n"),
            ("loose.gcsl", "1 // 0\n"),
        ],
    );
    let check = |path| {
        Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .args(["check", "--color", "never", path])
            .current_dir(dir)
            .output()
            .unwrap()
    };
    for path in ["project/tool.gcsls", "loose.gcsl"] {
        let output = check(path);
        assert!(output.status.success(), "{output:?}");
        assert!(output.stdout.is_empty());
        assert!(output.stderr.is_empty());
    }

    std::fs::write(
        dir.join("project/tool.gcsls"),
        "import count from lib\ncount + module_only\n",
    )
    .unwrap();
    let output = check("project/tool.gcsls");
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("tool.gcsls:2:"), "{output:?}");
    assert!(stderr(&output).contains("module_only"), "{output:?}");
}

#[test]
fn run_reads_standard_input() {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(["run", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"let x = 20\nx + 1\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(stdout(&output), "21\n");
}

#[test]
fn an_empty_object_is_not_printed() {
    let output = gcsl2(&["run", "-e", "let _x = 1"]);
    assert!(output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty());
}

#[test]
fn warnings_are_shown_but_the_program_runs() {
    let output = gcsl2(&["run", "--color", "never", "-e", "let x = 1\n2"]);
    assert!(output.status.success());
    assert_eq!(stdout(&output), "2\n");
    assert!(
        stderr(&output).starts_with("warning: `x` is never used\n"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn run_reports_errors_on_standard_error_and_fails() {
    let output = gcsl2(&["run", "--color", "never", "-e", "1 / 0"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = stderr(&output);
    assert!(stderr.starts_with("error: division by zero\n"), "{stderr}");
    assert!(stderr.contains("<program>:1:5"), "{stderr}");
}

#[test]
fn a_missing_file_is_reported() {
    let output = gcsl2(&["run", "/nonexistent/config.gcsl"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).starts_with("error: cannot read `/nonexistent/config.gcsl`"));
}

#[test]
fn color_is_off_when_standard_error_is_not_a_terminal() {
    let output = gcsl2(&["run", "-e", "1 +"]);
    assert!(!stderr(&output).contains('\x1b'));
}

#[test]
fn color_can_be_forced() {
    let output = gcsl2(&["run", "--color", "always", "-e", "1 +"]);
    assert!(stderr(&output).contains('\x1b'));
}
