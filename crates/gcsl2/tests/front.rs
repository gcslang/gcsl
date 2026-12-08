//! Reading and parsing on demand, on the host's threads: what is read,
//! that many threads give the same result as one, and parsing and
//! checking a whole module.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use gcsl2::diagnostics::{Color, render};
use gcsl2::{
    DirEntry, Host, Jobs, MemoryHost, Options, Sequential, SourceMap, check_definitions,
    check_module, parse_module, run_file, run_file_with,
};

/// A host holding `files`, which counts how often each file is read.
struct Counting {
    files: MemoryHost,
    reads: Mutex<BTreeMap<PathBuf, usize>>,
}

impl Counting {
    fn new(files: &[(&str, &str)]) -> Self {
        Self {
            files: files.iter().fold(MemoryHost::new(), |host, (path, text)| {
                host.with_file(*path, *text)
            }),
            reads: Mutex::new(BTreeMap::new()),
        }
    }
}

impl Host for Counting {
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        self.files.read_dir(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        *self
            .reads
            .lock()
            .unwrap()
            .entry(path.to_path_buf())
            .or_default() += 1;
        self.files.read_file(path)
    }

    fn find_module(&self, name: &str, importer: Option<&Path>) -> Option<PathBuf> {
        self.files.find_module(name, importer)
    }
}

/// Jobs run on threads of the test's own, as a host's would be, which
/// counts the jobs.
struct Threads {
    jobs: AtomicUsize,
}

impl Threads {
    fn new() -> Self {
        Self {
            jobs: AtomicUsize::new(0),
        }
    }
}

impl Jobs for Threads {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        self.jobs.fetch_add(count, Ordering::Relaxed);
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        job(index);
                    }
                });
            }
        });
    }
}

/// A module of several directories, with errors in several files.
const MODULE: &[(&str, &str)] = &[
    ("/proj/mod.gcsl", "base = 1"),
    (
        "/proj/a.gcsl",
        "import libs/helpers\nfirst = helpers.join(\"a\", 1)",
    ),
    ("/proj/b.gcsl", "second = base + \"x\"\nthird = (1 +"),
    (
        "/proj/libs/helpers/h.gcsl",
        "fn join(a: String, b: String): String { a + b }\nunused = nothing",
    ),
    ("/proj/libs/helpers/i.gcsl", "x = ]"),
    ("/proj/libs/unread/u.gcsl", "never = 1"),
    ("/proj/libs/unread/v.gcsl", "never2 = 2"),
    ("/proj/nested/mod.gcsl", "inner = 1"),
    ("/proj/tool.gcsls", "1"),
];

#[test]
fn only_the_files_a_run_reaches_are_read_each_once() {
    let host = Arc::new(Counting::new(MODULE));
    let mut sources = SourceMap::new();
    run_file(
        &mut sources,
        host.clone(),
        &Options::new(),
        "/proj/a.gcsl".as_ref(),
    )
    .unwrap();
    let reads = host.reads.lock().unwrap().clone();
    let read: Vec<&str> = reads.keys().map(|path| path.to_str().unwrap()).collect();
    assert_eq!(
        read,
        [
            "/proj/a.gcsl",
            "/proj/b.gcsl",
            "/proj/libs/helpers/h.gcsl",
            "/proj/libs/helpers/i.gcsl",
            "/proj/mod.gcsl",
        ]
    );
    assert!(reads.values().all(|count| *count == 1), "{reads:?}");
}

#[test]
fn parsing_on_the_hosts_threads_gives_the_same_outcome() {
    let mut one = SourceMap::new();
    let sequential = run_file_with(
        &mut one,
        Arc::new(Counting::new(MODULE)),
        &Options::new(),
        &Sequential,
        "/proj/a.gcsl".as_ref(),
    )
    .unwrap();
    let threads = Threads::new();
    let mut many = SourceMap::new();
    let parallel = run_file_with(
        &mut many,
        Arc::new(Counting::new(MODULE)),
        &Options::new(),
        &threads,
        "/proj/a.gcsl".as_ref(),
    )
    .unwrap();
    assert!(threads.jobs.load(Ordering::Relaxed) > 0);
    let shown = render(&sequential.diagnostics, &one, Color::Never);
    assert!(
        shown.contains("b.gcsl") && shown.contains("i.gcsl"),
        "{shown}"
    );
    assert_eq!(shown, render(&parallel.diagnostics, &many, Color::Never));
    assert_eq!(one.len(), many.len());
}

#[test]
fn a_whole_module_is_parsed_but_not_one_nested_in_it_nor_a_script() {
    let threads = Threads::new();
    let mut sources = SourceMap::new();
    let parsed = parse_module(
        &mut sources,
        Arc::new(Counting::new(MODULE)),
        &Options::new(),
        &threads,
        "/proj/libs/helpers".as_ref(),
    )
    .unwrap();
    assert_eq!(parsed.top, Path::new("/proj"));
    let paths: Vec<&str> = parsed
        .files
        .iter()
        .map(|file| file.path.to_str().unwrap())
        .collect();
    assert_eq!(
        paths,
        [
            "/proj/mod.gcsl",
            "/proj/a.gcsl",
            "/proj/b.gcsl",
            "/proj/libs/helpers/h.gcsl",
            "/proj/libs/helpers/i.gcsl",
            "/proj/libs/unread/u.gcsl",
            "/proj/libs/unread/v.gcsl",
        ]
    );
    // Each file's identifier is its place in the source map.
    for file in &parsed.files {
        assert_eq!(sources.file(file.file).name(), file.path.to_str().unwrap());
        assert_eq!(
            file.parse.syntax().to_string(),
            &**sources.file(file.file).text()
        );
    }
    insta::assert_snapshot!(render(&parsed.diagnostics, &sources, Color::Never));
    // On one thread, the same.
    let mut one = SourceMap::new();
    let sequential = parse_module(
        &mut one,
        Arc::new(Counting::new(MODULE)),
        &Options::new(),
        &Sequential,
        "/proj/a.gcsl".as_ref(),
    )
    .unwrap();
    assert_eq!(
        render(&sequential.diagnostics, &one, Color::Never),
        render(&parsed.diagnostics, &sources, Color::Never)
    );
}

#[test]
fn a_path_in_no_module_has_no_module_to_parse() {
    let mut sources = SourceMap::new();
    let error = parse_module(
        &mut sources,
        Arc::new(Counting::new(&[("/scripts/a.gcsl", "1")])),
        &Options::new(),
        &Sequential,
        "/scripts".as_ref(),
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "`/scripts` is in no module");
}

#[test]
fn a_whole_module_is_checked_as_one_program() {
    let mut sources = SourceMap::new();
    let checked = check_module(
        &mut sources,
        Arc::new(Counting::new(MODULE)),
        &Options::new(),
        &Sequential,
        "/proj/libs".as_ref(),
    )
    .unwrap();
    assert_eq!(checked.top, Path::new("/proj"));
    insta::assert_snapshot!(render(&checked.diagnostics, &sources, Color::Never));
}

#[test]
fn checking_a_module_on_many_threads_gives_the_same_diagnostics_each_time() {
    let mut one = SourceMap::new();
    let sequential = check_module(
        &mut one,
        Arc::new(Counting::new(MODULE)),
        &Options::new(),
        &Sequential,
        "/proj".as_ref(),
    )
    .unwrap();
    let expected = render(&sequential.diagnostics, &one, Color::Never);
    assert!(sequential.diagnostics.len() > 3, "{expected}");
    for _ in 0..50 {
        let threads = Threads::new();
        let mut many = SourceMap::new();
        let parallel = check_module(
            &mut many,
            Arc::new(Counting::new(MODULE)),
            &Options::new(),
            &threads,
            "/proj".as_ref(),
        )
        .unwrap();
        assert!(threads.jobs.load(Ordering::Relaxed) > 0);
        assert_eq!(expected, render(&parallel.diagnostics, &many, Color::Never));
    }
}

#[test]
fn directories_that_read_each_other_check_alike_on_many_threads() {
    // As `tests/modules.rs` has them: no value needs itself in the first,
    // and two do in the second, which is reported each time.
    let quiet: &[(&str, &str)] = &[
        ("/proj/mod.gcsl", ""),
        ("/proj/a/a.gcsl", "import b\nx = 1\nz = b.y + 1"),
        ("/proj/b/b.gcsl", "import a\ny = a.x + 1"),
    ];
    let cycle: &[(&str, &str)] = &[
        ("/proj/mod.gcsl", ""),
        ("/proj/a/a.gcsl", "import b\nx = b.y"),
        ("/proj/b/b.gcsl", "import a\ny = a.x"),
    ];
    for (files, reported) in [(quiet, false), (cycle, true)] {
        for round in 0..20 {
            let jobs: Box<dyn Jobs> = if round % 2 == 0 {
                Box::new(Threads::new())
            } else {
                Box::new(Sequential)
            };
            let mut sources = SourceMap::new();
            let checked = check_module(
                &mut sources,
                Arc::new(Counting::new(files)),
                &Options::new(),
                &*jobs,
                "/proj".as_ref(),
            )
            .unwrap();
            let shown = render(&checked.diagnostics, &sources, Color::Never);
            assert_eq!(
                shown.contains("is used before its value is made"),
                reported,
                "{shown}"
            );
            assert_eq!(checked.diagnostics.len(), usize::from(reported), "{shown}");
        }
    }
}

/// A module whose definitions are checked alone: `join` has a mistake,
/// `both` calls one of another directory, and `reads` reads a field of the
/// directory above, which it takes from the answer for that directory's
/// statements.
const DEFINITIONS: &[(&str, &str)] = &[
    ("/proj/mod.gcsl", "base = 1"),
    (
        "/proj/libs/helpers/h.gcsl",
        "fn join(a: String, b: String): String { a + 1 }\nfn twice(a: String) { a + a }",
    ),
    (
        "/proj/app/main.gcsl",
        "import libs/helpers\nfn both(): String { helpers.twice(\"x\") }\nfn reads() { base + 1 }\nfn wrong(): Int { both() }",
    ),
];

#[test]
fn definitions_checked_alone_on_many_threads_are_as_on_one() {
    let check = |jobs: &dyn Jobs| {
        let mut sources = SourceMap::new();
        let checked = check_definitions(
            &mut sources,
            Arc::new(Counting::new(DEFINITIONS)),
            &Options::new(),
            jobs,
            "/proj".as_ref(),
        )
        .unwrap();
        (
            checked.checked,
            checked.not_alone,
            render(&checked.diagnostics, &sources, Color::Never),
        )
    };
    let (checked, not_alone, expected) = check(&Sequential);
    assert_eq!((checked, not_alone), (5, 0));
    // What each definition reports is what checking its module reports in
    // it.
    let mut sources = SourceMap::new();
    let module = check_module(
        &mut sources,
        Arc::new(Counting::new(DEFINITIONS)),
        &Options::new(),
        &Sequential,
        "/proj".as_ref(),
    )
    .unwrap();
    assert_eq!(
        expected,
        render(&module.diagnostics, &sources, Color::Never)
    );
    for _ in 0..20 {
        assert_eq!(
            check(&Threads::new()),
            (checked, not_alone, expected.clone())
        );
    }
}

/// Jobs on twelve threads.
struct Twelve;

impl Jobs for Twelve {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..12 {
                scope.spawn(|| {
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        if index >= count {
                            break;
                        }
                        job(index);
                    }
                });
            }
        });
    }
}

#[test]
fn the_prelude_and_io_load_alike_whichever_is_reached_first() {
    // `print.gcsl`, a file of the prelude, imports `io`, whose `Writer`
    // and `Error::Io` see the prelude's `Error` by scope. One file prints,
    // so the prelude's file is loaded and then `io`; the other imports
    // `io` and writes without printing, so `io` is loaded first, and the
    // prelude's file not at all. Each runs the same on one thread and on
    // twelve.
    let files: &[(&str, &str)] = &[
        ("/proj/mod.gcsl", ""),
        (
            "/proj/printing/a.gcsl",
            "fn show(x: Int) -> {} { print(x) }\nfn both() -> {} { show(1)\neprint(2) }\nboth()",
        ),
        (
            "/proj/writing/a.gcsl",
            "import \"io\"\nfn show(x: Int) -> {} { io.stdout.write(\"{x}\\n\") }\nshow(3)",
        ),
    ];
    for (path, stdout, stderr) in [
        ("/proj/printing/a.gcsl", "1\n", "2\n"),
        ("/proj/writing/a.gcsl", "3\n", ""),
    ] {
        for round in 0..10 {
            let jobs: Box<dyn Jobs> = if round % 2 == 0 {
                Box::new(Sequential)
            } else {
                Box::new(Twelve)
            };
            let mut sources = SourceMap::new();
            let outcome = run_file_with(
                &mut sources,
                Arc::new(Counting::new(files)),
                &Options::new(),
                &*jobs,
                path.as_ref(),
            )
            .unwrap();
            let shown = render(&outcome.diagnostics, &sources, Color::Never);
            assert!(outcome.diagnostics.is_empty(), "{path}: {shown}");
            assert_eq!(
                (&*outcome.stdout, &*outcome.stderr),
                (stdout, stderr),
                "{path}"
            );
            let names: Vec<&str> = (0..sources.len())
                .map(|index| {
                    sources
                        .file(gcsl2::FileId::from_index(u32::try_from(index).unwrap()))
                        .name()
                })
                .collect();
            assert_eq!(
                names.contains(&"<prelude/print.gcsl>"),
                path.contains("printing"),
                "{path}: {names:?}"
            );
            assert!(names.contains(&"<standard module io>"), "{path}: {names:?}");
        }
    }
}
