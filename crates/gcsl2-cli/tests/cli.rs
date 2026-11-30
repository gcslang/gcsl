//! Running the `gcsl2` command.

use std::process::{Command, Output};

fn gcsl2(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(args)
        .env_remove("NO_COLOR")
        .output()
        .expect("gcsl2 runs")
}

#[test]
fn eval_prints_the_value() {
    let output = gcsl2(&["eval", "1 + 2 * 3"]);
    assert!(output.status.success());
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "7\n");
    assert!(output.stderr.is_empty());
}

#[test]
fn an_expression_can_start_with_a_minus() {
    let output = gcsl2(&["eval", "-7 // 2"]);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), "-4\n");
}

#[test]
fn eval_reports_errors_on_standard_error_and_fails() {
    let output = gcsl2(&["eval", "--color", "never", "1 / 0"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.starts_with("error: division by zero\n"), "{stderr}");
    assert!(stderr.contains("<expression>:1:5"), "{stderr}");
}

#[test]
fn color_is_off_when_standard_error_is_not_a_terminal() {
    let output = gcsl2(&["eval", "1 +"]);
    assert!(!String::from_utf8(output.stderr).unwrap().contains('\x1b'));
}

#[test]
fn color_can_be_forced() {
    let output = gcsl2(&["eval", "--color", "always", "1 +"]);
    assert!(String::from_utf8(output.stderr).unwrap().contains('\x1b'));
}
