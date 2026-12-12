//! Measure checking and rendering separately on a file with one report
//! per line. Run with `cargo run --release -p gcsl2 --example diagnostics`.
//! Compare the output sizes and hashes between builds with the same Rust
//! toolchain. The hash is only a check on the fixture, not a stable ID.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use gcsl2::{
    MemoryHost, Options, Sequential, SourceMap, check_file,
    diagnostics::{Color, render},
};

fn main() {
    for kind in ["spaces", "unknown", "unused"] {
        for count in [100, 200, 400, 800, 1600] {
            let source: String = (0..count)
                .map(|i| match kind {
                    "spaces" => format!("x{i:05}={i}\n"),
                    "unknown" => format!("x{i:05} = typo{i:05}\n"),
                    _ => format!("let x{i:05} = {i}\n"),
                })
                .collect();
            let path = Path::new("/s.gcsl");
            let host = Arc::new(MemoryHost::new().with_file(path, source));
            let mut times = Vec::new();
            let mut rendering = Vec::new();
            let mut output = None;
            for _ in 0..5 {
                let mut map = SourceMap::new();
                let start = Instant::now();
                let checked =
                    check_file(&mut map, host.clone(), &Options::new(), &Sequential, path)
                        .expect("in-memory file");
                times.push(start.elapsed());
                assert_eq!(checked.diagnostics.len(), count);
                let start = Instant::now();
                let text = render(&checked.diagnostics, &map, Color::Never);
                rendering.push(start.elapsed());
                let mut hash = DefaultHasher::new();
                text.hash(&mut hash);
                let sample = (text.len(), hash.finish());
                assert_eq!(*output.get_or_insert(sample), sample);
            }
            times.sort_unstable();
            rendering.sort_unstable();
            let (bytes, hash) = output.unwrap();
            println!(
                "{kind} {count} {bytes} {hash:016x} check={:?} render={:?}",
                times[2], rendering[2]
            );
        }
    }
}
