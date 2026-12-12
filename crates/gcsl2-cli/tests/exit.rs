//! An exit leaves the embedding process in control.
use std::process::Command;

use gcsl2::{Options, Stop, Want, command};

#[test]
fn the_command_returns_the_status_without_printing_a_result() {
    for (expr, code) in [
        ("process.exit()", 0),
        ("try process.exit(42) catch 9", 42),
        ("process.exit(-1)", 255),
        ("process.exit(2 ** 100 + 5)", 5),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .args(["run", "-e", &format!("import \"process\"\n{expr}")])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        assert!(output.stdout.is_empty(), "{output:?}");
    }
}

#[test]
fn an_embedded_exit_ends_the_request_without_killing_the_caller() {
    let loaded = command::load_text(
        "example.gcsls",
        "import \"process\"\nprocess.exit(7)",
        Options::new(),
        Vec::new(),
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let mut request = program.request(Want::Complete(program.root()));
    for _ in 0..2 {
        let Stop::Finished(Err(exit)) = request.run() else {
            panic!("expected an exit")
        };
        assert!(exit.is_abort());
        assert_eq!(exit.exit_status(), Some(7));
    }
}
