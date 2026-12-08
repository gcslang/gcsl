//! Prepares the prelude's files when `gcsl2` is built: `src/prelude.gcsl`
//! and each `.gcsl` file in `src/prelude/`. Each is copied into
//! `OUT_DIR/prelude/`, with its syntax tree prepared beside it
//! ([`gcsl2_syntax::prepared`]), in a file of the same name ending
//! `.tree`; the crate includes both from there, so the text a program shows
//! is always the text its tree was parsed from. A file that does not parse
//! cleanly gets an empty tree, and is parsed when it is used, with its
//! diagnostics. See "Preparing the prelude when `gcsl2` is built" in
//! `docs/design/prelude-and-statements.md`.
//!
//! Cargo runs this again when a file of the prelude changes, and when
//! `gcsl2-syntax` does, since this is built with it.

use std::path::{Path, PathBuf};

use gcsl2_diagnostics::FileId;

fn main() {
    println!("cargo::rerun-if-changed=src/prelude.gcsl");
    println!("cargo::rerun-if-changed=src/prelude");
    let out =
        PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("prelude");
    std::fs::create_dir_all(&out).expect("the build's own directory can be written");
    let mut files = vec![PathBuf::from("src/prelude.gcsl")];
    let mut library: Vec<PathBuf> = std::fs::read_dir("src/prelude")
        .expect("the prelude's library is in src/prelude")
        .map(|entry| entry.expect("src/prelude can be listed").path())
        .filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "gcsl")
        })
        .collect();
    library.sort();
    files.extend(library);
    for path in files {
        prepare(&path, &out);
    }
}

/// Copies the file at `path` into `out`, with its tree prepared beside it.
fn prepare(path: &Path, out: &Path) {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("cannot read `{}`: {error}", path.display()));
    let parse = gcsl2_syntax::parse(FileId::from_index(0), &text);
    let prepared = gcsl2_syntax::prepared::prepare(&text, &parse).unwrap_or_else(|| {
        println!(
            "cargo::warning=`{}` does not parse cleanly, so it is parsed when it is used",
            path.display()
        );
        Vec::new()
    });
    let name = path.file_name().expect("a file has a name");
    let mut tree = name.to_owned();
    tree.push(".tree");
    write(&out.join(name), text.as_bytes());
    write(&out.join(tree), &prepared);
}

fn write(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes)
        .unwrap_or_else(|error| panic!("cannot write `{}`: {error}", path.display()));
}
