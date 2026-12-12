//! Evaluate a script using only the operations each test supplies.
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{Bindings, Load, MemoryHost, Options, Program, Sequential, Stop, Want};

pub fn check(bindings: Bindings, source: &str) {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings,
        },
        "test.gcsls",
        &format!("{source}\ntrue"),
    );
    let diagnostics = |items: &[_]| render(items, &loaded.sources, Color::Never);
    assert!(
        loaded.diagnostics.is_empty(),
        "{}\n{source}",
        diagnostics(&loaded.diagnostics)
    );
    let p = loaded.program.unwrap();
    match p.request(Want::Complete(p.root())).run() {
        Stop::Finished(Ok(_)) => {}
        Stop::Finished(Err(failure)) => panic!(
            "{}\n{source}",
            diagnostics(std::slice::from_ref(&failure.diagnostic))
        ),
        Stop::Waiting(_) => panic!("missing host operation\n{source}"),
    }
}
