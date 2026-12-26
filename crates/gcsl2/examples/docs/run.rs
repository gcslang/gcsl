//! The program that the page "Run a program" in docs/learn shows, one region at a time.

// region: imports
use std::path::Path;
use std::sync::Arc;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{Bindings, FromGcsl, Load, MemoryHost, Options, Program, Sequential, Stop, Want};
// endregion

// region: load
fn load(text: &str) -> Option<Program> {
    let loaded = Program::load_text(
        Load {
            files: Arc::new(MemoryHost::new()),
            options: Options::new(),
            module_name: None,
            jobs: &Sequential,
            bindings: Bindings::standard(),
        },
        "backup.gcsls",
        text,
    );
    eprint!(
        "{}",
        render(&loaded.diagnostics, &loaded.sources, Color::Never)
    );
    loaded.program
}
// endregion

// region: ask
fn folders(program: &Program) -> Option<Vec<String>> {
    let mut request = program.request(Want::Complete(program.root()));
    match request.run() {
        Stop::Finished(Ok(value)) => Vec::from_gcsl(&value).ok(),
        Stop::Finished(Err(failure)) => {
            let report = std::slice::from_ref(&*failure.diagnostic);
            eprint!("{}", render(report, program.sources(), Color::Never));
            None
        }
        Stop::Waiting(_) => unreachable!("nothing here is answered later"),
    }
}
// endregion

// region: disk
struct Disk;

impl gcsl2::Files for Disk {
    fn read_file(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<gcsl2::DirEntry>> {
        std::fs::read_dir(path)?
            .map(|entry| {
                let entry = entry?;
                Ok(gcsl2::DirEntry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    is_dir: entry.path().is_dir(),
                })
            })
            .collect()
    }

    fn find_module(&self, name: &str, _importer: Option<&Path>) -> Option<std::path::PathBuf> {
        let folder = Path::new("/usr/share/backup/gcsl").join(name);
        folder.is_dir().then_some(folder)
    }
}
// endregion

fn main() {
    // region: main
    let program = load(r#"for name in ["Pictures", "Music"] { "/home/ada/{name}" }"#).unwrap();
    assert_eq!(
        folders(&program).unwrap(),
        ["/home/ada/Pictures", "/home/ada/Music"]
    );
    // endregion

    assert!(load("1 + nope").is_none());
    assert!(folders(&load("[throw \"no disk\"]").unwrap()).is_none());

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mod.gcsl"), "home = \"/home/ada\"").unwrap();
    std::fs::write(dir.path().join("photos.gcsl"), "[\"{home}/Pictures\"]").unwrap();
    let path = dir.path().join("photos.gcsl");
    // region: file
    let load = Load {
        files: Arc::new(Disk),
        options: Options::new(),
        module_name: None,
        jobs: &Sequential,
        bindings: Bindings::standard(),
    };
    let loaded = Program::load_file(load, &path).expect("the file can be read");
    // endregion
    assert!(loaded.diagnostics.is_empty(), "{:?}", loaded.diagnostics);
    assert_eq!(
        folders(&loaded.program.unwrap()).unwrap(),
        ["/home/ada/Pictures"]
    );
}
