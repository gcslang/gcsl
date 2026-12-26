//! The program that the page "Add your own functions" in docs/learn shows, one region at a time.

use std::sync::Arc;

use gcsl2::{
    Answer, Bindings, FromGcsl, HostData, Identity, IntoError, Key, Load, MemoryHost, Mismatch,
    Options, Program, Sequential, Stop, Value, Want,
};

// region: error
struct NoDisk(String);

impl IntoError for NoDisk {
    fn error_type() -> Option<&'static str> {
        Some("app:Error::NoDisk")
    }

    fn into_error(self, program: &Program) -> Result<Answer, Mismatch> {
        let fields = Value::object([(Key::from("path"), Value::from(self.0))]);
        let error = program
            .make("app:Error::NoDisk", fields)
            .map_err(|error| Mismatch::new(error.to_string()))?;
        Ok(Answer::Error(error))
    }
}
// endregion

// region: type
struct Snapshot {
    number: u64,
}

impl HostData for Snapshot {
    fn identity(&self) -> Identity {
        Identity::from_bytes(&self.number.to_le_bytes())
    }

    fn debug(&self) -> String {
        format!("<snapshot {}>", self.number)
    }
}
// endregion

fn main() {
    // region: declare
    let files = MemoryHost::new()
        .with_file("/app/mod.gcsl", include_str!("app.gcsl"))
        .with_module("app", "/app");
    // endregion

    // region: bind
    let mut bindings = Bindings::standard();
    bindings.function("app:freeSpace", |disk: String| {
        if disk == "/mnt/backup" {
            Ok(120_i64)
        } else {
            Err(NoDisk(disk))
        }
    });
    // endregion
    // region: bind-type
    bindings
        .extern_type::<Snapshot>("app:Snapshot")
        .function("app:takeSnapshot", |_folder: String| {
            Arc::new(Snapshot { number: 7 })
        })
        .function("app:Snapshot.number", |snapshot: Arc<Snapshot>| {
            snapshot.number as i64
        });
    // endregion

    let loaded = Program::load_text(
        Load {
            files: Arc::new(files),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings,
        },
        "backup.gcsls",
        include_str!("backup.gcsls"),
    );
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    let program = loaded.program.unwrap();
    let Stop::Finished(Ok(value)) = program.request(Want::Complete(program.root())).run() else {
        panic!("the script finishes");
    };
    assert_eq!(
        Vec::<String>::from_gcsl(&value).unwrap(),
        ["there's no /mnt/usb", "120 GB", "snapshot 7"]
    );
}
