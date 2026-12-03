//! Measures what a session reuses after an edit, on a module the `scale`
//! example generates.
//!
//! ```text
//! session DIR THREADS EDITS
//! ```
//!
//! Analyzes the module at `DIR` in a new session, with `THREADS` threads
//! for what is done as jobs, then changes the body of one function in one
//! file, as unsaved text, and analyzes it again: once without moving
//! anything after it, once inserting text, which moves what follows it in
//! the file. Then it makes `EDITS` such edits, analyzing after each, and
//! prints the memory the process holds as it goes. Times are printed, and,
//! with the `count-computations` feature, how many computations of each
//! kind of question each analysis began, how many times it was cut short
//! and restarted, and how long each phase of it took. Before the edits, it
//! analyzes the module again with nothing changed, and after an edit to a
//! file it does not load. Run it with an optimized build.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use gcsl2::{DirEntry, Host, Jobs, Options, Session};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [dir, threads, edits] = &args[..] else {
        eprintln!("usage: session DIR THREADS EDITS");
        std::process::exit(2);
    };
    let dir = Path::new(dir);
    let jobs = Threads(threads.parse().expect("a count"));
    let edits: usize = edits.parse().expect("a count");
    let count = std::fs::read_dir(dir.join("pkgs"))
        .expect("a module the scale example made")
        .count();
    let file = dir.join(format!("pkgs/p{:04}/a.gcsl", count / 2));
    let text = std::fs::read_to_string(&file).expect("readable");
    let body = "sum(xs) * 2";
    assert!(text.contains(body), "the scale example's module");

    let mut session = Session::new(Arc::new(Disk), &Options::new());
    let analyze = |session: &mut Session, what: &str| {
        let start = Instant::now();
        let analysis = session.analyze_module(&jobs, dir).expect("a module");
        let took = start.elapsed();
        assert!(
            analysis.diagnostics.is_empty(),
            "the module is checked clean"
        );
        println!("{what}: {:.3} s", took.as_secs_f64());
        computations(session);
        took
    };
    let cold = analyze(&mut session, "cold");
    memory("after the cold analysis");
    graph(&session);
    analyze(&mut session, "nothing changed");
    // A script of the module's top, which the module does not load.
    let script = dir.join("run/few.gcsls");
    let few = std::fs::read_to_string(&script).expect("the scale example's module");
    session.set_text(&script, format!("{few}\n# Changed.\n"));
    analyze(&mut session, "a file the module does not load changed");
    session.clear_text(&script);
    // The same length: nothing after it in the file moves.
    session.set_text(&file, text.replacen(body, "sum(xs) * 3", 1));
    let same = analyze(&mut session, "a body changed in place");
    // Longer: what follows it in the file moves.
    session.set_text(&file, text.replacen(body, "sum(xs) * 2 + 0", 1));
    let moved = analyze(&mut session, "a body changed, moving what follows");
    println!(
        "against the cold analysis: {:.0}% and {:.0}%",
        same.as_secs_f64() * 100.0 / cold.as_secs_f64(),
        moved.as_secs_f64() * 100.0 / cold.as_secs_f64()
    );
    let start = Instant::now();
    for edit in 1..=edits {
        session.set_text(&file, text.replacen(body, &format!("sum(xs) * {edit}"), 1));
        session.analyze_module(&jobs, dir).expect("a module");
        if [1, 10, 50, 100, 200, 500].contains(&edit) || edit == edits {
            memory(&format!("after {edit} edits"));
        }
    }
    if edits > 0 {
        println!(
            "{edits} edits: {:.3} s each",
            start.elapsed().as_secs_f64() / edits as f64
        );
    }
}

/// Prints the computations the session has begun since last asked, and
/// how long each phase of the request took.
#[cfg(feature = "count-computations")]
fn computations(session: &Session) {
    for (kind, count) in session.computations() {
        println!("  {kind}: {count}");
    }
    for (phase, took) in session.phases() {
        println!("  {phase}: {:.3} s", took.as_secs_f64());
    }
}

#[cfg(not(feature = "count-computations"))]
fn computations(_: &Session) {}

/// Prints the cycles of definitions that may use each other, and how many
/// definitions each may use.
#[cfg(feature = "count-computations")]
fn graph(session: &Session) {
    let (cycles, used) = session.definition_graph();
    println!(
        "definitions: {}, in cycles: {} cycles of {} definitions, the largest {}",
        used.len(),
        cycles.len(),
        cycles.iter().sum::<usize>(),
        cycles.first().copied().unwrap_or(0)
    );
    let mut sorted = used.clone();
    sorted.sort_unstable();
    let at = |share: usize| sorted.get(sorted.len() * share / 100).copied().unwrap_or(0);
    println!(
        "definitions each may use: {} in all, median {}, 99th percentile {}, most {}",
        used.iter().sum::<usize>(),
        at(50),
        at(99),
        sorted.last().copied().unwrap_or(0)
    );
}

#[cfg(not(feature = "count-computations"))]
fn graph(_: &Session) {}

/// Prints the memory the process holds now, and has held at most.
fn memory(when: &str) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let field = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .map_or("?", str::trim)
            .to_owned()
    };
    println!(
        "memory {when}: {} held, {} at most",
        field("VmRSS:"),
        field("VmHWM:")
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
