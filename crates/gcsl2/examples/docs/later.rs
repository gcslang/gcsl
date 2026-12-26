//! The program that the page "Answer later" in docs/learn shows, one region at a time.

use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use gcsl2::{
    Answer, Bindings, FromGcsl, Load, MemoryHost, OperationCall, Options, Program, Sequential,
    Stop, Want,
};

fn main() {
    // region: bind
    let mut bindings = Bindings::standard();
    bindings.function("app:size", |call: &OperationCall<'_>, folder: String| {
        let (pending, fulfil) = call.pending();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(200)); // this could be slow work
            fulfil.value(folder.len() as i64);
        });
        Answer::Pending(pending)
    });
    // endregion

    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: Some("app"),
            jobs: &Sequential,
            bindings,
        },
        "sizes.gcsls",
        include_str!("sizes.gcsls"),
    );
    let program = loaded.program.expect("the script is right");
    let start = Instant::now();

    // region: run
    let mut request = program.request(Want::Complete(program.root()));
    let value = loop {
        match request.run() {
            Stop::Finished(result) => break result,
            Stop::Waiting(demands) => {
                let (wake, woken) = mpsc::channel();
                for demand in &demands {
                    let wake = wake.clone();
                    demand.on_settled(move || {
                        let _ = wake.send(());
                    });
                }
                woken.recv().expect("one of them is answered");
            }
        }
    };
    // endregion

    let sizes = Vec::<i64>::from_gcsl(&value.unwrap()).unwrap();
    assert_eq!(sizes, [8, 5, 9]);
    assert!(start.elapsed() < Duration::from_millis(500), "they overlap");
}
