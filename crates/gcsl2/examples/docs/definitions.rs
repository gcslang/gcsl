//! The program that the page "List tests and builds" in docs/learn shows, one region at a time.

use std::sync::Arc;

use gcsl2::{Bindings, Load, MemoryHost, Options, Program, Sequential, Stop, Want};

fn main() {
    // region: kinds
    let files = MemoryHost::new()
        .with_file("/runner/mod.gcsl", include_str!("runner.gcsl"))
        .with_module("runner", "/runner");
    // endregion

    let loaded = Program::load_text(
        Load {
            files: Arc::new(files),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::standard(),
        },
        "weeks.gcsls",
        include_str!("weeks.gcsls"),
    );
    let program = loaded.program.expect("the script is right");
    let mut lines = Vec::new();

    // region: list
    for entry in program.definitions() {
        if &*entry.kind_key != "runner:test" {
            continue;
        }
        let name = &entry.definition.name;
        for (property, value) in entry.definition.properties() {
            lines.push(format!("{name} has {property} {value}"));
        }

        let call = Want::Call {
            callable: entry.callable,
            args: vec![],
        };
        lines.push(match program.request(call).run() {
            Stop::Finished(Ok(_)) => format!("{name}: ok"),
            Stop::Finished(Err(failure)) => format!("{name}: {}", failure.diagnostic.message),
            Stop::Waiting(_) => unreachable!("nothing here is answered later"),
        });
    }
    // endregion

    assert_eq!(
        lines,
        [
            "whole_week: ok",
            "one_day has runner:timeout { seconds = 300 }",
            "one_day: assertion failed: weeks(1) == 0\n  weeks(1) is 0.14285714285714285",
        ]
    );
}
