//! Measures how the front end scales with a program's size and with
//! threads, on a module it generates.
//!
//! ```text
//! scale gen DIR COUNT        writes a module of COUNT directories at DIR
//! scale parse DIR THREADS    parses every file of the module at DIR
//! scale check DIR THREADS    checks every file of the module at DIR
//! scale analyze DIR THREADS  checks every file of the module at DIR,
//!                            keeping what tools need
//! scale definitions DIR THREADS
//!                            checks each top-level definition of the
//!                            module at DIR alone, as jobs
//! scale run FILE             runs FILE, on one thread
//! ```
//!
//! Each command does one thing, so that the peak memory of a process
//! measures it. Times are printed; run it with an optimized build. The
//! module's top holds `run/all.gcsls`, which reads every directory, and
//! `run/few.gcsls`, which reads five. Each directory, `pkgs/pNNNN`, has
//! two files of about 1 kB, with types, definitions that call one
//! another, loops, strings and an import of a directory near it.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use gcsl2::{DirEntry, Host, Jobs, Options, SourceMap};

/// The first file of each directory.
const FIRST: &str = r#"type Version = { major: Int; minor: Int; name: String }
type Shape = enum
type Shape::Square = { side: Int }
type Shape::Rect = { width: Int; height: Int }
fn bump(v: Version): Version { { major = v.major; minor = v.minor + 1; name = v.name } }
fn area(s: Shape): Int {
    match s { Shape::Square => s.side * s.side; Shape::Rect => s.width * s.height; Any => 0 }
}
fn sum(xs: List<Int>): Int {
    let mut t = 0
    for x in xs { if x > 2 { t += x * 2 } else { t += 1 } }
    t
}
fn label(names: List<String>, by: String): String {
    let mut text = ""
    for i, item in names { text := if i == 0 { item } else { "{text}{by}{item}" } }
    text
}
fn firstBig(xs: List<Int>, limit: Int) {
    for x in xs { if x > limit { return x } }
    none
}
fn twice(xs: List<Int>): Int { sum(xs) * 2 }
fn both(xs: List<Int>) { twice(xs) + sum(xs) + area(Shape::Rect{ width = 2; height = 3 }) }
version = bump({ major = 1; minor = INDEX; name = "pINDEX" })
square = area(Shape::Square{ side = INDEX })
"#;

/// The second file of each directory, after its import.
const SECOND: &str = r#"let mut acc = 0
for n in 0..10 { acc += sum([n, n + 1, n + 2]) }
total = acc + both([1, 2]) + PREVIOUS
names = label(["a", "b", "c"], "-")
fn describe(v: Version): String { "{v.name} {v.major}.{v.minor}" }
shown = describe(version)
big = firstBig([1, 5, INDEX], 3)
counts = for k in ["x", "y", "z"] { { key = k; size = sum([1, 2]) } }
let mut seen = []
for c in counts { if c.size > 2 { seen += [c.key] } }
picked = seen
"#;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["gen", dir, count] => generate(Path::new(dir), count.parse().expect("a count")),
        ["parse", dir, threads] => parse(Path::new(dir), threads.parse().expect("a count")),
        ["check", dir, threads] => check(Path::new(dir), threads.parse().expect("a count")),
        ["analyze", dir, threads] => analyze(Path::new(dir), threads.parse().expect("a count")),
        ["definitions", dir, threads] => {
            definitions(Path::new(dir), threads.parse().expect("a count"));
        }
        ["run", file] => run(Path::new(file)),
        _ => {
            eprintln!(
                "usage: scale gen DIR COUNT | parse DIR THREADS | check DIR THREADS | analyze DIR THREADS | definitions DIR THREADS | run FILE"
            );
            std::process::exit(2);
        }
    }
}

/// Writes a module of `count` directories at `dir`.
fn generate(dir: &Path, count: usize) {
    let write = |path: PathBuf, text: &str| {
        std::fs::create_dir_all(path.parent().expect("in a directory")).expect("writable");
        std::fs::write(path, text).expect("writable");
    };
    write(dir.join("mod.gcsl"), "");
    for index in 0..count {
        let at = dir.join(format!("pkgs/p{index:04}"));
        let shown = index.to_string();
        write(at.join("a.gcsl"), &FIRST.replace("INDEX", &shown));
        let near = index - index % 10;
        let (import, previous) = if near == index {
            (String::new(), "0".to_owned())
        } else {
            (
                format!("import pkgs/p{near:04} as near\n"),
                "near.total".to_owned(),
            )
        };
        let second = SECOND
            .replace("INDEX", &shown)
            .replace("PREVIOUS", &previous);
        write(at.join("b.gcsl"), &format!("{import}{second}"));
    }
    for (name, reach) in [("all", count), ("few", count.min(5))] {
        let imports: String = (0..reach)
            .map(|index| format!("import pkgs/p{index:04}\n"))
            .collect();
        let totals: Vec<String> = (0..reach)
            .map(|index| format!("p{index:04}.total"))
            .collect();
        write(
            dir.join(format!("run/{name}.gcsls")),
            &format!("{imports}result = [{}]\n", totals.join(", ")),
        );
    }
}

/// Parses every file of the module at `dir` on `threads` threads.
fn parse(dir: &Path, threads: usize) {
    let jobs = Threads(threads);
    let mut sources = SourceMap::new();
    let start = Instant::now();
    let module = gcsl2::parse_module(&mut sources, Arc::new(Disk), &Options::new(), &jobs, dir)
        .expect("a module");
    let took = start.elapsed();
    report("parse", threads, module.files.len(), took);
}

/// Checks every file of the module at `dir`, with `threads` threads for
/// what is done as jobs.
fn check(dir: &Path, threads: usize) {
    let jobs = Threads(threads);
    let mut sources = SourceMap::new();
    let start = Instant::now();
    let module = gcsl2::check_module(&mut sources, Arc::new(Disk), &Options::new(), &jobs, dir)
        .expect("a module");
    let took = start.elapsed();
    assert!(module.diagnostics.is_empty(), "the module is checked clean");
    report("check", threads, sources.len() - 1, took);
}

/// Analyzes every file of the module at `dir` for tools, as jobs on
/// `threads` threads where checking is: see `gcsl2::analyze_module`.
fn analyze(dir: &Path, threads: usize) {
    let jobs = Threads(threads);
    let mut sources = SourceMap::new();
    let start = Instant::now();
    let analysis =
        gcsl2::analyze_module(&mut sources, Arc::new(Disk), &Options::new(), &jobs, dir)
            .expect("a module");
    let took = start.elapsed();
    assert!(
        analysis.diagnostics.is_empty(),
        "the module is checked clean"
    );
    let files = sources.len() - 1;
    let occurrences: usize = (0..sources.len())
        .map(|index| {
            let file = gcsl2::FileId::from_index(u32::try_from(index).expect("few files"));
            analysis.occurrences(file).len()
        })
        .sum();
    println!(
        "{} symbols, {occurrences} occurrences",
        analysis.symbols().count()
    );
    report("analyze", threads, files, took);
}

/// Checks each top-level definition of the module at `dir` alone, as jobs
/// on `threads` threads.
fn definitions(dir: &Path, threads: usize) {
    let jobs = Threads(threads);
    let mut sources = SourceMap::new();
    let start = Instant::now();
    let checked =
        gcsl2::check_definitions(&mut sources, Arc::new(Disk), &Options::new(), &jobs, dir)
            .expect("a module");
    let took = start.elapsed();
    assert!(
        checked.diagnostics.is_empty(),
        "the module is checked clean"
    );
    println!(
        "{} definitions checked alone, {} not",
        checked.checked, checked.not_alone
    );
    report("definitions", threads, sources.len() - 1, took);
}

/// Runs `file` on one thread.
fn run(file: &Path) {
    let mut sources = SourceMap::new();
    let start = Instant::now();
    let outcome =
        gcsl2::run_file(&mut sources, Arc::new(Disk), &Options::new(), file).expect("readable");
    let took = start.elapsed();
    assert!(
        outcome.diagnostics.is_empty(),
        "{}",
        gcsl2::diagnostics::render(
            &outcome.diagnostics,
            &sources,
            gcsl2::diagnostics::Color::Never
        )
    );
    report("run", 1, sources.len(), took);
}

/// Prints a measurement of `files` files.
fn report(what: &str, threads: usize, files: usize, took: std::time::Duration) {
    let per_file = took.as_secs_f64() * 1e6 / files.max(1) as f64;
    println!(
        "{what}: {threads} threads, {files} files, {:.3} s, {per_file:.1} µs per file",
        took.as_secs_f64()
    );
}

/// Jobs on this many threads, each taking the next job until none are
/// left.
struct Threads(usize);

impl Jobs for Threads {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        let next = AtomicUsize::new(0);
        let work = || {
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                if index >= count {
                    break;
                }
                job(index);
            }
        };
        std::thread::scope(|scope| {
            for _ in 1..self.0 {
                scope.spawn(work);
            }
            work();
        });
    }
}

/// The disk.
struct Disk;

impl Host for Disk {
    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<DirEntry>> {
        std::fs::read_dir(path)?
            .map(|entry| {
                let entry = entry?;
                Ok(DirEntry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    is_dir: entry.file_type()?.is_dir(),
                })
            })
            .collect()
    }

    fn read_file(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn find_module(&self, _name: &str, _importer: Option<&Path>) -> Option<PathBuf> {
        None
    }
}
