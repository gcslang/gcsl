//! The tests that hold each stage to its stack, run again in a build with
//! optimizations, as real builds are.
//!
//! How much of the stack a function takes depends on what is inlined into
//! it, so a stage that keeps to its stack without optimizations can
//! overflow with them: the parser did, nested 512 deep, before
//! `PARSE_STACK`. The ordinary test run is without them, so this test runs
//! those tests through `cargo test --release`, in a build directory of its
//! own under `target/`, which keeps the release build out of the way of the
//! run it is part of.

use std::path::Path;
use std::process::Command;

/// The test targets whose tests hold a stage to its stack, by package.
const TARGETS: [(&str, &str); 4] = [
    ("gcsl2-syntax", "parse"),
    ("gcsl2", "run"),
    ("gcsl2", "types"),
    ("gcsl2-engine", "engine"),
];

/// The words in the names of those tests.
const FILTERS: [&str; 3] = ["overflow", "stack", "deep"];

/// Those not run again: a long chain of fields does not recurse, and the
/// parser takes 28 seconds over it even with optimizations (PEI-1840).
const SKIPPED: [&str; 1] = ["long_field_chains_are_refused_without_overflowing"];

#[test]
fn stages_keep_to_their_stacks_when_optimized() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(&root)
        .env("CARGO_TARGET_DIR", root.join("target/optimized"))
        .args(["test", "--release", "--quiet"]);
    for (package, target) in TARGETS {
        command.args(["-p", package, "--test", target]);
    }
    command.arg("--").args(FILTERS);
    for skipped in SKIPPED {
        command.args(["--skip", skipped]);
    }
    let output = command.output().expect("cargo runs");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
