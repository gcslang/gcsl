//! A session gives exactly what a one-shot function gives for the same
//! files, after any edits: long random sequences of edits to a module of
//! several directories, each followed by asking the session and a fresh
//! one-shot function, and comparing their answers.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;

use gcsl2_diagnostics::{Diagnostic, SourceMap};

use super::Session;
use crate::analysis::{Analysis, with_file_names};
use crate::{DirEntry, Host, Jobs, MemoryHost, Options, Sequential};

#[test]
fn only_runs_link_a_file_and_all_requests_check_the_same_program() {
    use super::FileRequest::{Analyze, Check, Run};
    let path = Path::new("/m/mod.gcsl");
    for (source, valid) in [
        ("import lib\nlib.twice(3)", true),
        (
            "import lib\nlet value = try lib.divide(0) catch 4\nvalue",
            true,
        ),
        (
            "import lib\nlet copy = { ...lib; count = 9 }\ncopy.read()",
            true,
        ),
        (
            "type Iter<T> = { value: T }\nfn copy<T>(item: T): Iter<T> { { value = item } }\ncopy(5)",
            true,
        ),
        ("import lib\nlib.twice(\"three\")", false),
        ("import lib\nfn failed() { lib.missing }\nfailed()", false),
    ] {
        let host = MemoryHost::new()
            .with_file(path, source)
            .with_file("/m/lib/a.gcsl",
                "count = 3\nfn read() { this.count }\nfn twice(n: Int) { n + n }\nfn divide(n: Int) { 6 // n }");
        let mut session = Session::new(Arc::new(host), &Options::new());
        // Switch modes within one engine. A run after a check must not
        // reuse answers from which executable code has been discarded.
        let first = session.file_checked(&Sequential, path, Check).unwrap();
        assert!(first.program.is_none());
        assert!(first.facts.is_none());
        for mode in [Run(None), Analyze, Check, Run(None)] {
            let other = session.file_checked(&Sequential, path, mode).unwrap();
            assert_eq!(first.diagnostics, other.diagnostics, "{source}");
            assert_eq!(first.ty, other.ty, "{source}");
            assert_eq!(other.facts.is_some(), matches!(mode, Analyze));
            assert_eq!(
                other.program.is_some(),
                valid && matches!(mode, Run(_)),
                "{source}: {:?}",
                other.diagnostics
            );
        }
    }
}

/// A disk whose files a test changes, as an editor's user does.
#[derive(Default)]
struct Disk(RwLock<MemoryHost>);

#[test]
fn parsing_follows_unsaved_directories_and_keeps_earlier_sources() {
    let host = Arc::new(MemoryHost::new().with_file("/m/mod.gcsl", ""));
    let mut session = Session::new(host, &Options::new());
    let top = Path::new("/m");
    let member = Path::new("/m/a/b/new.gcsl");
    session.set_text(member, "value = 1");
    let first = session.parse_module(&Sequential, top).unwrap();
    let sources = session.sources();
    assert_eq!(first.files.len(), 2);
    let file = first.files[1].file;
    assert_eq!(first.files[1].path, member);
    assert_eq!(session.file(member), Some(file));
    let marker = Path::new("/m/a/mod.gcsl");
    session.set_text(marker, "");
    assert_eq!(
        session.parse_module(&Sequential, top).unwrap().files.len(),
        1
    );
    session.clear_text(marker);
    session.set_text(member, "value = 2");
    let updated = session.parse_module(&Sequential, top).unwrap();
    assert_eq!(updated.files[1].file, file);
    assert_eq!(session.sources().file(file).text().as_ref(), "value = 2");
    session.clear_text(member);
    assert_eq!(
        session.parse_module(&Sequential, top).unwrap().files.len(),
        1
    );
    assert_eq!(sources.file(file).text().as_ref(), "value = 1");
}

#[test]
fn unsaved_children_extend_the_listing_in_path_order_without_crossing_into_siblings() {
    let disk = MemoryHost::new()
        .with_file("/m/p/z.gcsl", "")
        .with_file("/m/p/lib/a.gcsl", "")
        .with_file("/m/p-/x.gcsl", "")
        .with_file("/m/p.other/y.gcsl", "");
    let mut session = Session::new(Arc::new(disk), &Options::new());
    for file in [
        "/m/p.other/tool.gcsl",
        "/m/p/z.gcsl",
        "/m/p/lib/b.gcsl",
        "/m/p/other/a.gcsl",
        "/m/p/other/b.gcsl",
        "/m/p/alpha.gcsl",
        "/m/p/lib",
        "/m/p/β.gcsl",
    ] {
        session.set_text(Path::new(file), "");
    }
    let listing = session.overlay.read_dir(Path::new("/m/p")).unwrap();
    let entries: Vec<_> = listing
        .iter()
        .map(|item| (item.name.as_str(), item.is_dir))
        .collect();
    assert_eq!(
        entries,
        [
            ("lib", true),
            ("z.gcsl", false),
            ("alpha.gcsl", false),
            ("lib", false),
            ("other", true),
            ("β.gcsl", false),
        ]
    );
}

#[test]
fn unsaved_files_do_not_mask_directory_errors() {
    struct Denied;
    impl Host for Denied {
        fn read_dir(&self, _: &Path) -> io::Result<Vec<DirEntry>> {
            Err(io::ErrorKind::PermissionDenied.into())
        }

        fn read_file(&self, _: &Path) -> io::Result<String> {
            Err(io::ErrorKind::PermissionDenied.into())
        }

        fn find_module(&self, _: &str, _: Option<&Path>) -> Option<PathBuf> {
            None
        }
    }
    let mut session = Session::new(Arc::new(Denied), &Options::new());
    session.set_text(Path::new("/secret/new.gcsl"), "");
    let error = session.overlay.read_dir(Path::new("/secret")).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
}

impl Disk {
    fn set(&self, files: &BTreeMap<PathBuf, String>) {
        *self.0.write().unwrap() = host_of(files);
    }
}

impl Host for Disk {
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        self.0.read().unwrap().read_dir(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        self.0.read().unwrap().read_file(path)
    }

    fn find_module(&self, name: &str, importer: Option<&Path>) -> Option<PathBuf> {
        self.0.read().unwrap().find_module(name, importer)
    }
}

/// A host holding `files`, and a module elsewhere that a quoted path
/// names.
fn host_of(files: &BTreeMap<PathBuf, String>) -> MemoryHost {
    files
        .iter()
        .fold(MemoryHost::new(), |host, (path, text)| {
            host.with_file(path, text.as_str())
        })
        .with_file("/ext/mod.gcsl", "fn shared(x: Int): Int { x }")
        .with_module("example.org/ext", "/ext")
}

/// Runs jobs on this many threads.
struct Threads(usize);

impl Jobs for Threads {
    fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
        let next = AtomicUsize::new(0);
        thread::scope(|scope| {
            for _ in 0..self.0 {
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

/// A random number generator with a fixed seed, so that a failure can be
/// repeated.
struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let next = self.0.wrapping_mul(0x2545_f491_4f6c_dd1d);
        usize::try_from(next >> 33).unwrap() % bound
    }

    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// The module's directories. A marker file in `/proj/app` makes it a
/// module of its own.
const DIRS: &[&str] = &[
    "/proj",
    "/proj/lib",
    "/proj/lib/deep",
    "/proj/app",
    "/proj/tools",
];

/// The names of the files a directory can hold, besides its marker.
const FILES: &[&str] = &["a.gcsl", "b.gcsl", "c.gcsl", "run.gcsls"];

const IMPORTS: &[&str] = &[
    "import lib",
    "import lib/deep",
    "import lib/deep as d",
    "import app",
    "import f0, v0 from lib",
    "import missing",
    "import \"./a.gcsl\"",
    "import \"example.org/ext\" as ext",
    "export * from lib",
    "export * from lib/deep",
    "export lib/deep",
];

const FNS: &[&str] = &["f0", "f1", "f2", "f3"];
const LETS: &[&str] = &["v0", "v1", "v2"];
const TYPES: &[&str] = &["T0", "T1"];
const PARAMS: &[&str] = &["", "x: Int", "x: Int, y: Int", "x: String", "x: T0"];
const RESULTS: &[&str] = &["", ": Int", ": String", ": T0", " -> Int"];
const BODIES: &[&str] = &[
    "1",
    "x",
    "x + 1",
    "\"s\"",
    "f0(1)",
    "f1(x)",
    "f2()",
    "lib.f0(2)",
    "deep.f2(1)",
    "d.f1(x)",
    "ext.shared(3)",
    "nope",
    "v0 + 1",
    "T0{ a = 1 }",
    "x.a",
    "let y = 2\n    y * 2",
    "for i in [1, 2] { i }",
];
const VALUES: &[&str] = &[
    "1",
    "f0(2)",
    "lib.v0",
    "v1 + 1",
    "T0{ a = 1 }",
    "\"t\"",
    "f1(\"no\")",
    "deep.v2",
    "app.v0",
    "deep.deep",
];
const SHAPES: &[&str] = &["{ a: Int }", "{ a: Int; b: String }", "Int | String"];
const BROKEN: &[&str] = &["fn broken( {", "let = 1", "v0 = (1 +", "type = {"];

/// A top-level declaration, by the places of its parts in the lists
/// above.
#[derive(Clone, Debug)]
enum Decl {
    Fn {
        name: usize,
        params: usize,
        result: usize,
        body: usize,
    },
    Let {
        name: usize,
        value: usize,
    },
    Type {
        name: usize,
        shape: usize,
    },
}

/// A file, as what it is made of.
#[derive(Clone, Debug, Default)]
struct FileModel {
    imports: Vec<usize>,
    decls: Vec<Decl>,
    /// A line that does not parse, and where it is among the declarations.
    broken: Option<(usize, usize)>,
}

impl FileModel {
    fn random(random: &mut Random) -> Self {
        let mut file = Self::default();
        for _ in 0..random.below(2) {
            file.imports.push(random.below(IMPORTS.len()));
        }
        for _ in 0..1 + random.below(4) {
            file.decls.push(Decl::random(random));
        }
        file
    }

    fn text(&self) -> String {
        let mut lines: Vec<String> = self
            .imports
            .iter()
            .map(|import| IMPORTS[*import].to_owned())
            .collect();
        for (index, decl) in self.decls.iter().enumerate() {
            if let Some((at, line)) = self.broken
                && at == index
            {
                lines.push(BROKEN[line].to_owned());
            }
            lines.push(decl.text());
        }
        if let Some((at, line)) = self.broken
            && at >= self.decls.len()
        {
            lines.push(BROKEN[line].to_owned());
        }
        lines.join("\n") + "\n"
    }
}

impl Decl {
    fn random(random: &mut Random) -> Self {
        match random.below(10) {
            0..6 => Self::Fn {
                name: random.below(FNS.len()),
                params: random.below(PARAMS.len()),
                result: random.below(RESULTS.len()),
                body: random.below(BODIES.len()),
            },
            6..9 => Self::Let {
                name: random.below(LETS.len()),
                value: random.below(VALUES.len()),
            },
            _ => Self::Type {
                name: random.below(TYPES.len()),
                shape: random.below(SHAPES.len()),
            },
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Fn {
                name,
                params,
                result,
                body,
            } => format!(
                "# Does something.\nfn {}({}){} {{\n    {}\n}}",
                FNS[*name], PARAMS[*params], RESULTS[*result], BODIES[*body]
            ),
            Self::Let { name, value } => format!("{} = {}", LETS[*name], VALUES[*value]),
            Self::Type { name, shape } => format!("type {} = {}", TYPES[*name], SHAPES[*shape]),
        }
    }
}

/// The files on disk and in the editor, as models, and the session told
/// of every change to them.
struct World {
    random: Random,
    disk: BTreeMap<PathBuf, FileModel>,
    /// The files open in the editor with unsaved text.
    open: BTreeMap<PathBuf, FileModel>,
    host: Arc<Disk>,
    session: Session,
    /// What has been done, to show when the answers differ.
    log: Vec<String>,
    /// Whether each analysis a one-shot function gives is also asked for
    /// on one thread and on twelve, which must give the same.
    across_threads: bool,
}

impl World {
    fn new(seed: u64) -> Self {
        let mut random = Random(seed);
        let mut disk = BTreeMap::new();
        disk.insert(
            PathBuf::from("/proj/mod.gcsl"),
            FileModel::random(&mut random),
        );
        for dir in &DIRS[1..] {
            for name in &FILES[..2] {
                disk.insert(Path::new(dir).join(name), FileModel::random(&mut random));
            }
        }
        disk.insert(
            PathBuf::from("/proj/tools/run.gcsls"),
            FileModel::random(&mut random),
        );
        let host = Arc::new(Disk::default());
        let session = Session::new(host.clone(), &Options::new());
        let world = Self {
            random,
            disk,
            open: BTreeMap::new(),
            host,
            session,
            log: vec![format!("seed {seed:#x}")],
            across_threads: false,
        };
        world.write_disk();
        world
    }

    /// The text of each file on disk.
    fn disk_texts(&self) -> BTreeMap<PathBuf, String> {
        self.disk
            .iter()
            .map(|(path, file)| (path.clone(), file.text()))
            .collect()
    }

    fn write_disk(&self) {
        self.host.set(&self.disk_texts());
    }

    /// The files as a one-shot function sees them: those on disk, under
    /// those open in the editor.
    fn effective(&self) -> MemoryHost {
        let mut texts = self.disk_texts();
        for (path, file) in &self.open {
            texts.insert(path.clone(), file.text());
        }
        host_of(&texts)
    }

    /// Every path a file can be at.
    fn paths() -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = DIRS
            .iter()
            .flat_map(|dir| FILES.iter().map(move |name| Path::new(dir).join(name)))
            .collect();
        paths.push(PathBuf::from("/proj/mod.gcsl"));
        paths.push(PathBuf::from("/proj/app/mod.gcsl"));
        paths
    }

    /// A file there is, on disk or open, and whether it is open.
    fn some_file(&mut self) -> Option<(PathBuf, bool)> {
        let mut all: Vec<(PathBuf, bool)> =
            self.open.keys().map(|path| (path.clone(), true)).collect();
        all.extend(
            self.disk
                .keys()
                .filter(|path| !self.open.contains_key(*path))
                .map(|path| (path.clone(), false)),
        );
        (!all.is_empty()).then(|| self.random.pick(&all).clone())
    }

    /// Changes a file there is with `change`, in the editor if it is open
    /// there, and otherwise on disk, telling the session.
    fn edit(&mut self, what: &str, change: impl FnOnce(&mut FileModel, &mut Random)) {
        let Some((path, open)) = self.some_file() else {
            return;
        };
        self.log.push(format!("{what} in {}", path.display()));
        if open {
            let file = self.open.get_mut(&path).unwrap();
            change(file, &mut self.random);
            let text = file.text();
            self.session.set_text(&path, text);
        } else {
            let file = self.disk.get_mut(&path).unwrap();
            change(file, &mut self.random);
            self.write_disk();
            self.tell_disk(&path);
        }
    }

    /// Tells the session that the file at `path` changed on disk: of the
    /// file, or sometimes of its directory, as a watcher might.
    fn tell_disk(&mut self, path: &Path) {
        if self.random.chance(15) {
            self.session.disk_changed(path.parent().unwrap());
        } else {
            self.session.disk_changed(path);
        }
    }

    /// Makes one random edit.
    fn step(&mut self) {
        match self.random.below(17) {
            0..3 => self.edit("change a body", |file, random| {
                for decl in &mut file.decls {
                    if let Decl::Fn { body, .. } = decl
                        && random.chance(50)
                    {
                        *body = random.below(BODIES.len());
                        return;
                    }
                }
            }),
            3 => self.edit("change a signature", |file, random| {
                for decl in &mut file.decls {
                    if let Decl::Fn { params, result, .. } = decl {
                        *params = random.below(PARAMS.len());
                        *result = random.below(RESULTS.len());
                        return;
                    }
                }
            }),
            4 => self.edit("add a declaration", |file, random| {
                let at = random.below(file.decls.len() + 1);
                file.decls.insert(at, Decl::random(random));
            }),
            5 => self.edit("remove a declaration", |file, random| {
                if !file.decls.is_empty() {
                    file.decls.remove(random.below(file.decls.len()));
                }
            }),
            6 => self.edit("add an import", |file, random| {
                file.imports.push(random.below(IMPORTS.len()));
            }),
            7 => self.edit("remove an import", |file, random| {
                if !file.imports.is_empty() {
                    file.imports.remove(random.below(file.imports.len()));
                }
            }),
            8 => self.edit("break or mend the syntax", |file, random| {
                file.broken = match file.broken {
                    Some(_) => None,
                    None => Some((
                        random.below(file.decls.len() + 1),
                        random.below(BROKEN.len()),
                    )),
                };
            }),
            9 => {
                // Add a file on disk, or remove one.
                let path = self.random.pick(&Self::paths()).clone();
                if self.disk.remove(&path).is_some() {
                    self.log.push(format!("remove {}", path.display()));
                } else {
                    self.log.push(format!("add {}", path.display()));
                    self.disk
                        .insert(path.clone(), FileModel::random(&mut self.random));
                }
                self.write_disk();
                self.tell_disk(&path);
            }
            10 => {
                // A marker file: mostly the one that makes `app` a module
                // of its own, and now and then the module's own.
                let path = if self.random.chance(85) {
                    PathBuf::from("/proj/app/mod.gcsl")
                } else {
                    PathBuf::from("/proj/mod.gcsl")
                };
                if self.disk.remove(&path).is_some() {
                    self.log
                        .push(format!("remove the marker {}", path.display()));
                } else {
                    self.log.push(format!("add the marker {}", path.display()));
                    self.disk.insert(path.clone(), FileModel::default());
                }
                self.write_disk();
                self.tell_disk(&path);
            }
            11 | 12 => {
                // Open a file in the editor, perhaps one not on disk, and
                // change it there.
                let path = self.random.pick(&Self::paths()).clone();
                let mut file = self
                    .open
                    .get(&path)
                    .or_else(|| self.disk.get(&path))
                    .cloned()
                    .unwrap_or_default();
                file.decls.push(Decl::random(&mut self.random));
                self.log.push(format!("edit {} unsaved", path.display()));
                self.session.set_text(&path, file.text());
                self.open.insert(path, file);
            }
            13 => {
                // Close a file in the editor without saving it.
                if let Some(path) = self.open.keys().next().cloned() {
                    self.log.push(format!("close {} unsaved", path.display()));
                    self.open.remove(&path);
                    self.session.clear_text(&path);
                }
            }
            14 => {
                // Save a file open in the editor, then close it.
                let paths: Vec<PathBuf> = self.open.keys().cloned().collect();
                if !paths.is_empty() {
                    let path = self.random.pick(&paths).clone();
                    self.log.push(format!("save and close {}", path.display()));
                    let file = self.open.remove(&path).unwrap();
                    self.disk.insert(path.clone(), file);
                    self.write_disk();
                    self.tell_disk(&path);
                    self.session.clear_text(&path);
                }
            }
            15 => {
                // Change a file on disk that is open in the editor, which
                // the editor's text hides until it is closed.
                let paths: Vec<PathBuf> = self.open.keys().cloned().collect();
                if !paths.is_empty() {
                    let path = self.random.pick(&paths).clone();
                    self.log.push(format!(
                        "change {} on disk under the editor",
                        path.display()
                    ));
                    self.disk
                        .insert(path.clone(), FileModel::random(&mut self.random));
                    self.write_disk();
                    self.tell_disk(&path);
                }
            }
            _ => {
                // Remove a whole directory, telling the session of it
                // alone.
                let dir = *self.random.pick(&DIRS[1..]);
                self.log.push(format!("remove the directory {dir}"));
                self.disk.retain(|path, _| !path.starts_with(dir));
                self.write_disk();
                self.session.disk_changed(Path::new(dir));
            }
        }
    }

    /// Asks the session, and a one-shot function of the same files, and
    /// checks that they give the same.
    fn compare(&mut self, round: usize) {
        // A panic in a request is reported with what led to it.
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.compare_requests(round);
        }));
        if let Err(panic) = result {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
                .unwrap_or_default();
            // A difference found is reported already.
            if message.contains(" differs after:\n") {
                std::panic::resume_unwind(panic);
            }
            self.same(
                "a request",
                "no panic".to_owned(),
                format!("a panic: {message}"),
            );
        }
    }

    fn compare_requests(&mut self, round: usize) {
        let jobs: &dyn Jobs = if round.is_multiple_of(5) {
            &Threads(4)
        } else {
            &Sequential
        };
        let host = Arc::new(self.effective());
        let options = Options::new();
        let top = Path::new("/proj");

        let mut sources = SourceMap::new();
        let once = crate::check_module(&mut sources, host.clone(), &options, jobs, top);
        let mine = self.session.check_module(jobs, top);
        self.same(
            "check_module",
            shown(
                once.map(|checked| (checked.top, checked.diagnostics)),
                &sources,
            ),
            shown(
                mine.map(|checked| (checked.top, checked.diagnostics)),
                &self.session.sources(),
            ),
        );

        if round.is_multiple_of(3) {
            self.same_on_threads("analyze_module", |sources, jobs| {
                crate::analyze_module(sources, host.clone(), &options, jobs, top)
            });
            let mut sources = SourceMap::new();
            let once = crate::analyze_module(&mut sources, host.clone(), &options, jobs, top)
                .map(|analysis| analysis.canonical(&sources));
            let mine = self
                .session
                .analyze_module(jobs, top)
                .map(|analysis| analysis.canonical(&self.session.sources()));
            self.same("analyze_module", errors(once), errors(mine));
        }

        if round.is_multiple_of(2) {
            let path = self.random.pick(&Self::paths()).clone();
            let once = crate::classify(host.clone(), &options, &path);
            let mine = self.session.classify(&path);
            self.same(
                &format!("classify {}", path.display()),
                errors(once.map(|target| format!("{target:?}"))),
                errors(mine.map(|target| format!("{target:?}"))),
            );

            let mut sources = SourceMap::new();
            let once = crate::check_file(&mut sources, host.clone(), &options, jobs, &path);
            let mine = self.session.check_file(jobs, &path);
            self.same(
                &format!("check_file {}", path.display()),
                shown(
                    once.map(|checked| (checked.path, checked.diagnostics)),
                    &sources,
                ),
                shown(
                    mine.map(|checked| (checked.path, checked.diagnostics)),
                    &self.session.sources(),
                ),
            );
        }

        if round % 4 == 1 {
            let path = self.random.pick(&Self::paths()).clone();
            self.same_on_threads(
                &format!("analyze_file {}", path.display()),
                |sources, jobs| crate::analyze_file(sources, host.clone(), &options, jobs, &path),
            );
            let mut sources = SourceMap::new();
            let once = crate::analyze_file(&mut sources, host, &options, jobs, &path)
                .map(|analysis| analysis.canonical(&sources));
            let mine = self
                .session
                .analyze_file(jobs, &path)
                .map(|analysis| analysis.canonical(&self.session.sources()));
            self.same(
                &format!("analyze_file {}", path.display()),
                errors(once),
                errors(mine),
            );
        }
    }

    /// If this world compares across threads, checks that `analyze`, a
    /// one-shot function's analysis, is the same on one thread as on
    /// twelve.
    fn same_on_threads(
        &self,
        what: &str,
        analyze: impl Fn(&mut SourceMap, &dyn Jobs) -> io::Result<Analysis>,
    ) {
        if !self.across_threads {
            return;
        }
        let canonical = |jobs: &dyn Jobs| {
            let mut sources = SourceMap::new();
            errors(analyze(&mut sources, jobs).map(|analysis| analysis.canonical(&sources)))
        };
        self.same(
            &format!(
                "{what} by one-shot functions, on one thread (shown as one-shot) and on twelve (shown as session),"
            ),
            canonical(&Sequential),
            canonical(&Threads(12)),
        );
    }

    fn same(&self, what: &str, once: String, mine: String) {
        assert!(
            once == mine,
            "{what} differs after:\n{}\n\nfiles on disk:\n{:#?}\n\nopen:\n{:#?}\n\none-shot:\n{once}\n\nsession:\n{mine}",
            self.log.join("\n"),
            self.disk_texts(),
            self.open
                .iter()
                .map(|(path, file)| (path, file.text()))
                .collect::<BTreeMap<_, _>>(),
        );
    }
}

/// A request's diagnostics, and the path it gives, as text with files by
/// name, or its error.
fn shown(result: io::Result<(PathBuf, Vec<Diagnostic>)>, sources: &SourceMap) -> String {
    errors(result.map(|(path, diagnostics)| {
        let mut text = format!("{}", path.display());
        for diagnostic in diagnostics {
            text += &format!("\n{diagnostic:?}");
        }
        with_file_names(&text, sources)
    }))
}

/// `result`, or its error's kind and message.
fn errors(result: io::Result<String>) -> String {
    result.unwrap_or_else(|error| format!("error {:?}: {error}", error.kind()))
}

#[test]
fn body_edits_only_recheck_the_affected_units() {
    let top = Path::new("/proj");
    let path = Path::new("/proj/a/main.gcsl");
    let host = Arc::new(MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file(path, "fn val() { 1 }\nfn other() { val() }")
        .with_file("/proj/b/lib.gcsl", "import a\nfn useA(): Int { a.other() }")
        .with_file("/proj/c/users.gcsl", "import b\nfn indirect() { b.useA() }")
        .with_file("/proj/d/data.gcsl", "type Name = distinct String\nfn named(x: Name): Name { x }\nfn next(x: Name) { named(x) }"));
    let mut session = Session::new(host.clone(), &Options::new());
    session.analyze_module(&Sequential, top).unwrap();
    session.computations();
    for body in ["2", "\"not an integer\"", "1 // 0", "missing", "4"] {
        let text = format!("fn val() {{ {body} }}\nfn other() {{ val() }}");
        session.set_text(path, text.clone());
        let actual = session.analyze_module(&Threads(3), top).unwrap();
        let counts = session.computations();
        assert_eq!(
            counts.get("ReusedDefinition"),
            Some(&2),
            "{body}: {counts:?}"
        );
        let mut fresh = Session::new(host.clone(), &Options::new());
        fresh.set_text(path, text);
        let expected = fresh.analyze_module(&Sequential, top).unwrap();
        assert_eq!(
            actual.canonical(&session.sources()),
            expected.canonical(&fresh.sources()),
            "{body}"
        );
    }
    // Even an apparently compatible parameter change requires new tables.
    session.set_text(path, "fn val(x: Int) { x }\nfn other() { val() }");
    assert!(
        !session
            .analyze_module(&Sequential, top)
            .unwrap()
            .diagnostics
            .is_empty()
    );
    assert!(!session.computations().contains_key("ReusedDefinition"));
}

#[test]
fn edits_defer_unanswered_captures_but_finish_the_batch_on_fallback() {
    let top = Path::new("/m");
    let path = Path::new("/m/recipe/main.gcsl");
    let source = |body: &str| {
        format!("base = 1\nfn value(): Int {{ {body} }}\nfn read() {{ value() }}\nanswer = read()")
    };
    let mut host = MemoryHost::new()
        .with_file("/m/mod.gcsl", "")
        .with_file(path, source("base"))
        .with_file(
            "/m/cycle/main.gcsl",
            "limit = 3\n\
             fn left(n: Int): Int { if n == 0 { limit } else { right(n - 1) } }\n\
             fn right(n: Int): Int { if n == 0 { limit } else { left(n - 1) } }",
        )
        .with_file("/m/other/main.gcsl", "x = 4\nfn get() { x }");
    let mut session = Session::new(Arc::new(host.clone()), &Options::new());
    // Removing the capture also makes its caller independently answerable.
    // An error forces the complete pass, including the untouched cycle.
    for (body, reused) in [
        ("base", Some(0)),
        ("base + 1", Some(2)),
        ("42", None),
        ("missing", Some(0)),
        ("base + 2", Some(2)),
    ] {
        let text = source(body);
        session.set_text(path, text.clone());
        host = host.with_file(path, text);
        let actual = session.analyze_module(&Threads(3), top).unwrap();
        let counts = session.computations();
        let mut sources = SourceMap::new();
        let fresh = crate::analyze_module(
            &mut sources,
            Arc::new(host.clone()),
            &Options::new(),
            &Sequential,
            top,
        )
        .unwrap();
        assert_eq!(
            actual.canonical(&session.sources()),
            fresh.canonical(&sources),
            "{body}"
        );
        // The new answer can change which facts the groups share. Either
        // path is valid as long as the resulting facts agree.
        let Some(reused) = reused else { continue };
        // Starting a definition can restart it when a worker still
        // needs its callee. Only a full batch asks for the cycle.
        assert_eq!(
            counts.contains_key("CheckGroup"),
            reused == 0,
            "{body}: {counts:?} {:?}",
            actual.diagnostics
        );
        if reused != 0 {
            assert!(counts["CheckDefinition"] < 5, "{body}: {counts:?}");
        }
        assert_eq!(
            counts.get("ReusedUnitStatements").copied().unwrap_or(0),
            reused,
            "{body}: {counts:?} {:?}",
            actual.diagnostics
        );
    }
}

#[test]
fn statement_reuse_preserves_every_fact_across_edits_in_separate_directories() {
    let top = Path::new("/proj");
    let path = Path::new("/proj/a/child/deeper/main.gcsl");
    let other = Path::new("/proj/other/main.gcsl");
    let source = |body: &str| {
        format!(
            "fn value() {{ {body} }}\nrecord = {{ key = value(); enabled = true }}\nanswer = record.key"
        )
    };
    // The empty intermediate directory must not hide the ancestor.
    // A sibling sees that same ancestor. The imported directory is
    // upstream of the edit and must also be checked for unused reads.
    let main = |body: &str| format!("import common\n{}", source(body));
    let mut host = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file("/proj/common/data.gcsl", "fn get(): Int { 3 }")
        .with_file("/proj/a/base.gcsl", "base = 10")
        .with_file("/proj/a/sibling/view.gcsl", "total = base + 1")
        .with_file(path, main("base + common.get()"))
        .with_file("/proj/user/main.gcsl", "import a/child/deeper\nused = deeper.answer")
        .with_file(other, source("42"))
        .with_file("/proj/independent/main.gcsl", "type Config = { name: String }\nfn read(c: Config) { c.name }\nx = read({ name = \"test\" })");
    let mut session = Session::new(Arc::new(host.clone()), &Options::new());
    for (file, text, reused) in [
        (path, main("base + common.get()"), 0),
        (path, main("base + common.get() + 3"), 2),
        (path, main("base + common.missing()"), 0),
        (path, main("base + common.get() + 12"), 2),
        (other, source("\"another type\""), 1),
    ] {
        session.set_text(file, text.clone());
        host = host.with_file(file, text);
        let actual = session.analyze_module(&Threads(3), top).unwrap();
        let counts = session.computations();
        let mut sources = SourceMap::new();
        let fresh = crate::analyze_module(
            &mut sources,
            Arc::new(host.clone()),
            &Options::new(),
            &Sequential,
            top,
        )
        .unwrap();
        assert_eq!(
            actual.canonical(&session.sources()),
            fresh.canonical(&sources)
        );
        assert_eq!(
            counts.get("ReusedUnitStatements").copied().unwrap_or(0),
            reused,
            "{counts:?} {:?}",
            actual.diagnostics
        );
    }
}

#[test]
fn shared_root_functions_are_checked_with_edited_packages() {
    let top = Path::new("/proj");
    let root = Path::new("/proj/mod.gcsl");
    let recipe = Path::new("/proj/a/lib.gcsl");
    let mut host = MemoryHost::new()
        .with_file(root, "fn release(v: String): String { v }")
        .with_file(recipe, "x = release(\"1\")")
        .with_file("/proj/app/main.gcsl", "import a\npin = a.x")
        .with_file("/proj/b/lib.gcsl", "y = release(\"2\")")
        .with_file(
            "/proj/c/lib.gcsl",
            "fn call() { release(\"3\") }\nz = call()",
        );
    let mut session = Session::new(Arc::new(host.clone()), &Options::new());
    for (file, text, skipped) in [
        (recipe, "x = release(\"1\")", 0),
        (recipe, "x = release(\"1.1\")", 2),
        (recipe, "x = 1", 2),
        (recipe, "x = release(2)", 0),
        (recipe, "x = release(\"4\")", 2),
        (root, "fn release(v: String): String { \"v{v}\" }", 0),
        (recipe, "x = release(\"5\")", 2),
        (
            root,
            "let suffix = \"-1\"\nfn release(v: String): String { v + suffix }",
            0,
        ),
        (recipe, "x = release(\"6\")", 0),
    ] {
        session.set_text(file, text.to_owned());
        host = host.with_file(file, text);
        let actual = session.analyze_module(&Threads(3), top).unwrap();
        let counts = session.computations();
        let mut sources = SourceMap::new();
        let fresh = crate::analyze_module(
            &mut sources,
            Arc::new(host.clone()),
            &Options::new(),
            &Sequential,
            top,
        )
        .unwrap();
        assert_eq!(
            actual.canonical(&session.sources()),
            fresh.canonical(&sources),
            "{text}"
        );
        assert_eq!(
            counts.get("ReusedUnitStatements").copied().unwrap_or(0),
            skipped,
            "{text}: {counts:?} {:?}",
            actual.diagnostics
        );
    }
}

#[test]
fn a_session_opened_on_an_error_recovers_statement_reuse() {
    let top = Path::new("/proj");
    let path = Path::new("/proj/a/lib.gcsl");
    let host = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "fn f(v: Int): Int { v }")
        .with_file(path, "x = f(\"bad\")")
        .with_file("/proj/b/lib.gcsl", "y = f(2)")
        .with_file("/proj/c/lib.gcsl", "z = f(3)");
    let mut session = Session::new(Arc::new(host), &Options::new());
    assert!(
        !session
            .analyze_module(&Sequential, top)
            .unwrap()
            .diagnostics
            .is_empty()
    );
    session.computations();
    // Keep independent bodies during the repair, then allow one clean
    // check to establish the statement facts the first analysis lacked.
    for n in 4..=7 {
        session.set_text(path, format!("x = f({n})"));
        let actual = session.analyze_module(&Sequential, top).unwrap();
        assert!(actual.diagnostics.is_empty());
        let counts = session.computations();
        if n == 4 {
            assert_eq!(counts.get("ReusedDefinition"), Some(&1));
        } else if n >= 6 {
            assert_eq!(counts.get("ReusedUnitStatements"), Some(&2));
        }
    }
}

#[test]
fn editing_every_statement_group_starts_a_new_baseline() {
    let top = Path::new("/proj");
    let a = Path::new("/proj/a/main.gcsl");
    let b = Path::new("/proj/b/main.gcsl");
    for root in ["", "fn helper(x: Int): Int { x }"] {
        let host = MemoryHost::new()
            .with_file("/proj/mod.gcsl", root)
            .with_file(a, "x = 0")
            .with_file(b, "x = 0");
        let mut session = Session::new(Arc::new(host), &Options::new());
        session.analyze_module(&Sequential, top).unwrap();
        session.computations();
        for (n, path, reused) in [(1, a, 1), (2, b, 0), (3, b, 1), (4, a, 0), (5, a, 1)] {
            session.set_text(path, format!("x = {n}"));
            let result = session.analyze_module(&Sequential, top).unwrap();
            assert!(result.diagnostics.is_empty());
            let counts = session.computations();
            assert_eq!(
                counts.get("ReusedUnitStatements").copied().unwrap_or(0),
                reused,
                "edit {n} with root {root:?}"
            );
        }
    }
}

#[test]
fn version_edits_recheck_importers_even_without_any_functions() {
    let top = Path::new("/proj");
    let path = Path::new("/proj/lib/package.gcsl");
    let source = |value: &str| format!("version = {value}\nmetadata = {{ pin = version }}");
    let mut host = MemoryHost::new()
        .with_file("/proj/mod.gcsl", "")
        .with_file(path, source("\"1.0\""))
        .with_file(
            "/proj/app/package.gcsl",
            "import lib\npinned = lib.metadata.pin",
        )
        .with_file(
            "/proj/other/package.gcsl",
            "version = \"2.0\"\nneeds = [version]",
        );
    let mut session = Session::new(Arc::new(host.clone()), &Options::new());
    for (text, skipped) in [
        (source("\"1.0\""), 0),
        (source("\"1.12\""), 1),
        (source("[1, 2]"), 1),
        (source("missing"), 0),
        (source("{ major = 3; minor = 0 }"), 1),
        (source("\"4\"").replace("version =", "version: String ="), 0),
    ] {
        session.set_text(path, text.clone());
        host = host.with_file(path, text.clone());
        let actual = session.analyze_module(&Threads(3), top).unwrap();
        let counts = session.computations();
        let mut sources = SourceMap::new();
        let fresh = crate::analyze_module(
            &mut sources,
            Arc::new(host.clone()),
            &Options::new(),
            &Sequential,
            top,
        )
        .unwrap();
        assert_eq!(
            actual.canonical(&session.sources()),
            fresh.canonical(&sources),
            "{text}"
        );
        assert_eq!(
            counts.get("ReusedUnitStatements").copied().unwrap_or(0),
            skipped,
            "{text}: {counts:?} {:?}",
            actual.diagnostics
        );
    }
}

#[test]
fn statement_reuse_leaves_top_level_effects_to_the_whole_program() {
    let top = Path::new("/m");
    let file = Path::new("/m/a/member.gcsl");
    let host = MemoryHost::new()
        .with_file("/m/mod.gcsl", "")
        .with_file(file, "fn first() { 1 }\na = first()")
        .with_file(
            "/m/b/second.gcsl",
            "fn step(n: Int) -> Int { n }\nb = step(1)",
        );
    let mut session = Session::new(Arc::new(host.clone()), &Options::new());
    let cold = session.analyze_module(&Sequential, top).unwrap();
    assert!(cold.diagnostics.is_empty(), "{:?}", cold.diagnostics);
    let edit = "fn first() { 999 }\na = first()";
    session.set_text(file, edit);
    let actual = session.analyze_module(&Sequential, top).unwrap();
    let counts = session.computations();
    assert!(counts.contains_key("ReusedDefinition"));
    assert!(!counts.contains_key("ReusedUnitStatements"));
    let mut sources = SourceMap::new();
    let fresh = crate::analyze_module(
        &mut sources,
        Arc::new(host.with_file(file, edit)),
        &Options::new(),
        &Sequential,
        top,
    )
    .unwrap();
    assert_eq!(
        actual.canonical(&session.sources()),
        fresh.canonical(&sources)
    );
}

#[test]
fn missing_imports_follow_uses_and_files_as_they_change() {
    let top = Path::new("/proj");
    let marker = Path::new("/proj/mod.gcsl");
    let dep = Path::new("/proj/dep/values.gcsl");
    let host = Arc::new(MemoryHost::new().with_file(marker, ""));
    let mut session = Session::new(host.clone(), &Options::new());
    for (body, present, reports) in [
        ("1", false, 0),
        ("dep.x", false, 1),
        ("dep.x", true, 0),
        ("dep.x", false, 1),
        ("1", false, 0),
    ] {
        let mut fresh = Session::new(host.clone(), &Options::new());
        for editor in [&mut session, &mut fresh] {
            editor.set_text(marker, format!("import dep\nfn read() {{ {body} }}"));
            if present {
                editor.set_text(dep, "x = 1");
            } else {
                editor.clear_text(dep);
            }
        }
        let edited = session.analyze_module(&Threads(3), top).unwrap();
        let expected = fresh.analyze_module(&Sequential, top).unwrap();
        assert_eq!(
            expected.diagnostics.len(),
            reports,
            "{body} {present}: {:?}",
            expected.diagnostics
        );
        assert_eq!(
            edited.canonical(&session.sources()),
            expected.canonical(&fresh.sources()),
            "{body} {present}"
        );
    }
}

#[test]
fn a_member_imported_as_a_file_invalidates_both_sets_of_users() {
    let top = Path::new("/proj");
    let path = Path::new("/proj/a/file.gcsl");
    let host = Arc::new(
        MemoryHost::new()
            .with_file("/proj/mod.gcsl", "")
            .with_file(path, "fn val() { 1 }")
            .with_file("/proj/b/main.gcsl", "import a\nfn useA(): Int { a.val() }")
            .with_file(
                "/proj/c/other.gcsl",
                "import \"../a/file.gcsl\"\nfn useB(): Int { file.val() }",
            )
            .with_file("/proj/d/lib.gcsl", "fn other() { 2 }"),
    );
    let mut session = Session::new(host.clone(), &Options::new());
    let mut fresh = Session::new(host, &Options::new());
    assert!(
        session
            .analyze_module(&Sequential, top)
            .unwrap()
            .diagnostics
            .is_empty()
    );
    for s in [&mut session, &mut fresh] {
        s.set_text(path, "fn val() { \"x\" }");
    }
    let edited = session.analyze_module(&Threads(3), top).unwrap();
    let expected = fresh.analyze_module(&Sequential, top).unwrap();
    assert_eq!(expected.diagnostics.len(), 2);
    assert_eq!(
        edited.canonical(&session.sources()),
        expected.canonical(&fresh.sources())
    );
}

/// After every random edit of a long sequence, a session gives what a
/// one-shot function gives for the same files: checking and analyzing the
/// module, classifying a path, and checking and analyzing what a file
/// reaches.
///
/// It runs two seeds of 110 edits. `GCSL2_SESSION_SEEDS` and
/// `GCSL2_SESSION_ROUNDS` give more of each, and `GCSL2_SESSION_FIRST`
/// the first seed, to search further.
#[test]
fn a_session_gives_what_a_one_shot_function_gives_after_any_edits() {
    random_edits(false);
}

/// The test above, with each analysis a one-shot function gives asked for
/// on one thread and on twelve too, which must give the same: an analysis
/// is the same on any number of threads. The edits are the same, and so
/// are the settings.
#[test]
fn an_analysis_is_the_same_on_any_number_of_threads_after_any_edits() {
    random_edits(true);
}

/// Makes the random edits of the tests above, and compares what is asked
/// after each, across threads too if `across_threads` is set.
fn random_edits(across_threads: bool) {
    let setting = |name: &str, default: u64| {
        std::env::var(name).map_or(default, |value| value.parse().expect("a number"))
    };
    let first = setting("GCSL2_SESSION_FIRST", 0x5eed_0001);
    let seeds = setting("GCSL2_SESSION_SEEDS", 2);
    let rounds = setting("GCSL2_SESSION_ROUNDS", 110);
    for seed in first..first + seeds {
        let mut world = World::new(seed);
        world.across_threads = across_threads;
        world.compare(0);
        for round in 1..=usize::try_from(rounds).expect("a number of rounds") {
            world.step();
            world.compare(round);
        }
    }
}

/// A session numbers files in the order it first found them, which edits
/// can make the opposite of a one-shot function's, and still gives the
/// same: the diagnostics, and the analysis, with the same symbols in the
/// same order, a field read that could have been written in either of
/// two files naming the first file's place first, and a name declared in
/// both with the first file's place first, and its comment.
#[test]
fn a_session_that_numbers_files_in_another_order_gives_the_same() {
    let mut files: BTreeMap<PathBuf, String> = [
        (
            "/proj/mod.gcsl",
            "import lib\nfn pick(flag: Bool): Int {\n    (if flag { lib.x } else { lib.y }).name\n}\nn = lib.config.c + lib.v\n",
        ),
        (
            "/proj/lib/c.gcsl",
            "import shared from other\n# From c.\nconfig.c = 2\ny = { name = 2 }\n",
        ),
        ("/proj/other/a.gcsl", "shared = 1\n"),
    ]
    .into_iter()
    .map(|(path, text)| (PathBuf::from(path), text.to_owned()))
    .collect();
    let host = Arc::new(Disk::default());
    host.set(&files);
    let mut session = Session::new(host.clone(), &Options::new());
    let top = Path::new("/proj");
    session.analyze_module(&Sequential, top).unwrap();
    let (b, c) = (Path::new("/proj/lib/b.gcsl"), Path::new("/proj/lib/c.gcsl"));
    files.insert(
        b.to_path_buf(),
        "import shared from other\n# From b.\nconfig.b = 1\nx = { name = 1 }\nv = 3\n".to_owned(),
    );
    files.insert(
        PathBuf::from("/proj/lib/d.gcsl"),
        "shared = 4\nv = 4\n".to_owned(),
    );
    host.set(&files);
    session.disk_changed(b);
    session.disk_changed(Path::new("/proj/lib/d.gcsl"));

    let mine = session.analyze_module(&Sequential, top).unwrap();
    let mut sources = SourceMap::new();
    let once = crate::analyze_module(
        &mut sources,
        host.clone(),
        &Options::new(),
        &Sequential,
        top,
    )
    .unwrap();
    let in_once = |path: &Path| {
        (0..u32::try_from(sources.len()).unwrap())
            .map(gcsl2_diagnostics::FileId::from_index)
            .find(|file| Path::new(sources.file(*file).name()) == path)
    };
    assert!(
        session.file(b) > session.file(c),
        "the session numbers c first"
    );
    assert!(
        in_once(b) < in_once(c),
        "a one-shot function numbers b first"
    );
    assert!(
        !once.diagnostics.is_empty(),
        "the names declared in several files are reported"
    );
    assert_eq!(mine.canonical(&session.sources()), once.canonical(&sources));
}

/// A file with an effect at its top level, mentioned by two files that a
/// session numbers in the opposite order to a one-shot function, is
/// warned about with the same file's mention: the first in the order the
/// files were found, whatever their numbers.
#[test]
fn a_session_names_the_same_first_mention_as_a_one_shot_function() {
    let mut files: BTreeMap<PathBuf, String> = [
        ("/proj/mod.gcsl", ""),
        (
            "/proj/lib/l.gcsl",
            "fn boom(m: String) -> Int { throw m }\nlet _e = boom(\"top\")\nv = 3\n",
        ),
        ("/proj/b.gcsl", "import lib\nw = lib.v\n"),
    ]
    .into_iter()
    .map(|(path, text)| (PathBuf::from(path), text.to_owned()))
    .collect();
    let host = Arc::new(Disk::default());
    host.set(&files);
    let mut session = Session::new(host.clone(), &Options::new());
    let top = Path::new("/proj");
    session.check_module(&Sequential, top).unwrap();
    let a = Path::new("/proj/a.gcsl");
    files.insert(a.to_path_buf(), "import lib\nu = lib.v\n".to_owned());
    host.set(&files);
    session.disk_changed(a);

    let mine = session.check_module(&Sequential, top);
    let mut sources = SourceMap::new();
    let once = crate::check_module(&mut sources, host, &Options::new(), &Sequential, top);
    assert!(
        session.file(Path::new("/proj/b.gcsl")) < session.file(a),
        "the session numbers b first"
    );
    let once = shown(
        once.map(|checked| (checked.top, checked.diagnostics)),
        &sources,
    );
    assert!(once.contains("mentioned here"), "{once}");
    assert_eq!(
        shown(
            mine.map(|checked| (checked.top, checked.diagnostics)),
            &session.sources()
        ),
        once
    );
}

/// A session follows a module whose marker file is removed, so that
/// there is no module, and given back; and a file open in the editor in a
/// directory that is not on disk, which is a directory of the module until
/// the file is closed.
#[test]
fn a_session_follows_a_module_that_goes_and_comes_back() {
    let mut world = World::new(0x5eed_0004);
    world.compare(0);
    let top = PathBuf::from("/proj/mod.gcsl");
    let marker = world.disk.remove(&top).unwrap();
    world.write_disk();
    world.session.disk_changed(&top);
    world.compare(1);
    world.disk.insert(top.clone(), marker);
    world.write_disk();
    world.session.disk_changed(&top);
    world.compare(2);

    let new = PathBuf::from("/proj/fresh/deeper/a.gcsl");
    let mut file = FileModel::random(&mut world.random);
    world.session.set_text(&new, file.text());
    world.open.insert(new.clone(), file.clone());
    world.compare(3);
    file.decls.push(Decl::random(&mut world.random));
    world.session.set_text(&new, file.text());
    world.open.insert(new.clone(), file);
    world.compare(4);
    world.open.remove(&new);
    world.session.clear_text(&new);
    world.compare(6);
}
