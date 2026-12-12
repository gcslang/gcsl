//! Finding, reading and parsing the files a program needs.
//!
//! A program is the file run and everything it needs. Loading reads the
//! file run, then follows its imports, by their syntax, wherever in a file
//! they are written: each import's path leads to a unit, whose files are
//! read and whose imports are followed in turn. A directory of a module is
//! read with every directory above it, up to its module's top, since its
//! files see their names. Nothing else is read: a module of hundreds of
//! directories costs only the ones the file run reaches. The checker is
//! then given the units and where each import leads: see
//! [`gcsl2_check::Modules`].
//!
//! # Paths
//!
//! - **A module's top** is the nearest directory, at or above a file's,
//!   that holds a marker file, `mod` or `MOD` with the extension of a file
//!   that is a member of its directory: `mod.gcsl`, or `MOD.jig` for a
//!   host that adds `.jig`.
//! - **An unquoted path** starts at the top of the importing file's module,
//!   with `/` between segments, each exactly a directory's name. It can lead
//!   into a module nested inside, which is then a tree of its own.
//! - **A quoted path that starts with `./` or `../`** is a place on disk,
//!   relative to the importing file's directory: a directory of a module,
//!   or a file, which then stands alone.
//! - **Any other quoted path** names a standard module or a module the host finds,
//!   and can go on to name a directory inside it:
//!   `"github.com/gcslib/cargo/output"`. The longest start of the path the
//!   host knows as a module's name is the module after standard names have
//!   been considered.
//!
//! Paths that lead to one directory, however they are written, give one
//! unit.
//!
//! # The prelude
//!
//! The prelude is a module of its own, loaded once every other unit is: the
//! language's file, and each of the library's files, as `print.gcsl`, that
//! a unit can use a name of. Its imports are then followed as any unit's,
//! so `io`, which `print.gcsl` imports, is loaded only for a program that
//! can print. A tool's request loads every file. See
//! [`Loader::load_prelude`].
//!
//! # Reading and parsing
//!
//! Files are read and parsed through the engine's questions: see
//! [`files`](crate::files). Loading asks for them in the order it finds
//! them, so that files and units get the same identifiers whatever runs
//! the parsing. The files of a directory are read and parsed as a set of
//! jobs, which run on the host's threads if it gives a way to run them.
//!
//! What each directory's unit is, and where each import's path leads, are
//! questions too: see [`units`](crate::units). Loading follows their
//! answers, giving each unit and file it reaches the next identifier. It
//! records the order in which it found the files, which is the order
//! diagnostics are shown in.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gcsl2_check::{Declarations, Modules, Unit, UnitFile, UnitId};
use gcsl2_diagnostics::{Diagnostic, FileId, Span, TextRange};
use gcsl2_engine::Jobs;
use gcsl2_syntax::SyntaxKind;
use gcsl2_syntax::ast::{Import, ImportPath};
use gcsl2_syntax::green::GreenRef;

use crate::Target;
use crate::declared::{Declared, Shared};
use crate::files::{Front, Parsed, Source, Text, io_error};
use crate::host::{FileKind, Files, Options, normalize};
use crate::units::{DirInfo, DirUnit, ImportError, ImportSpec, ImportTarget, UnitKey, file_name};

/// A program, loaded: its units, where its imports lead, the file run and
/// its unit, and the problems found loading it.
pub(crate) struct Loaded {
    pub(crate) modules: Modules,
    pub(crate) entry: UnitId,
    pub(crate) file: FileId,
    /// The file run's path, normalized.
    pub(crate) path: PathBuf,
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// Every file loaded, in the order the loader found them, which is the
    /// order of the source as a reader of the program meets it.
    pub(crate) order: Vec<FileId>,
}

/// What the loader keeps about a unit, to follow its imports.
struct UnitInfo {
    /// Where it is, which names it to questions.
    key: UnitKey,
    /// The top of the module its unquoted paths start at, if it is in one.
    top: Option<PathBuf>,
    /// The path of each of its files.
    paths: Vec<PathBuf>,
}

struct Loader<'a> {
    front: &'a Front,
    jobs: &'a dyn Jobs,
    host: &'a dyn Files,
    options: &'a Options,
    modules: Modules,
    /// The first name that led to each module or standalone file. The
    /// entry has the name the host gave it, which can be absent.
    module_names: HashMap<UnitKey, Option<Arc<str>>>,
    diagnostics: Vec<Diagnostic>,
    /// The unit of each directory loaded, by its path.
    dir_units: HashMap<PathBuf, UnitId>,
    /// The unit of each file loaded to stand alone, by its path.
    file_units: HashMap<PathBuf, UnitId>,
    /// The unit of each added extension's prelude, by the extension's
    /// place in the options.
    preludes: HashMap<usize, UnitId>,
    standard: HashMap<&'static str, UnitId>,
    /// The names of the prelude's library that each unit's files read, as
    /// names, found where its imports are: what decides which of the
    /// library's files a program loads ([`Loader::load_prelude`]).
    reads: HashMap<UnitId, HashSet<Arc<str>>>,
    /// Every name the program's files read after a dot or declare as a
    /// definition or a static value: the names of the methods it can use,
    /// or whose own methods can clash with the prelude's, which decide
    /// whether it loads the files of the prelude's library loaded by need
    /// ([`gcsl2_check::PreludeNames::by_need`]).
    methods: HashSet<Arc<str>>,
    /// The prelude's files that import nothing, which are not walked for
    /// imports: what they read is known already
    /// ([`gcsl2_check::PreludeNames`]), and decides nothing once the
    /// prelude is loaded.
    unwalked: HashSet<FileId>,
    /// Whether the program loads every file of the prelude, whatever it
    /// reads: for tools, which offer every name the prelude declares.
    whole_prelude: bool,
    /// What is kept about each unit, by its identifier's order.
    info: Vec<UnitInfo>,
    /// The units whose imports are still to be followed.
    pending: Vec<UnitId>,
    /// Every file loaded, in the order found.
    order: Vec<FileId>,
}

/// Loads the program whose file run is at `path`, asking `front` for its
/// files, and parsing many at once as jobs that `jobs` runs.
///
/// # Errors
///
/// If the file at `path` cannot be read.
///
/// If `whole_prelude` is set, every file of the prelude is loaded, as tools
/// need it: see [`Loader::load_prelude`].
pub(crate) fn load(
    front: &Front,
    jobs: &dyn Jobs,
    path: &Path,
    module_name: Option<&str>,
    whole_prelude: bool,
) -> std::io::Result<Loaded> {
    load_entry(front, jobs, path, false, module_name, whole_prelude)
}

/// Loads a file supplied as text, with a path for its relative imports.
pub(crate) fn load_text(
    front: &mut Front,
    jobs: &dyn Jobs,
    name: &str,
    text: &str,
    module_name: Option<&str>,
) -> Loaded {
    let path = normalize(Path::new(name));
    let source = Source::Path(path.clone());
    front.env().file_named(&source, Some(name));
    front.set(&Text(source), Ok(Arc::from(text)));
    load_entry(front, jobs, &path, true, module_name, false).expect("the entry's text was supplied")
}

fn load_entry(
    front: &Front,
    jobs: &dyn Jobs,
    path: &Path,
    text: bool,
    module_name: Option<&str>,
    whole_prelude: bool,
) -> std::io::Result<Loaded> {
    let (path, target) = if text {
        (path.to_path_buf(), Target::Alone { module: None })
    } else {
        classify(front, path)?
    };
    let mut loader = Loader::new(front, jobs);
    loader.whole_prelude = whole_prelude;
    let name = module_name.map(Arc::from);
    match &target {
        Target::Member { top, .. } => {
            loader.module_names.insert(UnitKey::Dir(top.clone()), name);
        }
        Target::Alone { module } => {
            if let Some(top) = module {
                loader
                    .module_names
                    .insert(UnitKey::Dir(top.clone()), name.clone());
            }
            loader
                .module_names
                .insert(UnitKey::Alone(path.clone()), name);
        }
    }
    let entry = match target {
        Target::Member { directory, .. } => loader.load_dir(&directory),
        Target::Alone { module } => loader.load_alone(&path, module),
    };
    let file = loader.info[entry.index()]
        .paths
        .iter()
        .position(|other| *other == path)
        .map(|index| loader.modules.unit(entry).files[index].file)
        .expect("the file run is a file of its unit");
    while let Some(unit) = loader.pending.pop() {
        loader.follow_imports(unit);
    }
    loader.load_prelude();
    loader.name_units();
    loader.share();
    loader.modules.set_order(loader.order.clone());
    Ok(Loaded {
        modules: loader.modules,
        entry,
        file,
        path,
        diagnostics: loader.diagnostics,
        order: loader.order,
    })
}

/// The file at `path`, normalized, and what it is to a run of it, which
/// [`load`] loads it as: a member of its directory's unit, or a unit of
/// its own.
///
/// # Errors
///
/// If the file at `path` cannot be read.
pub(crate) fn classify(front: &Front, path: &Path) -> std::io::Result<(PathBuf, Target)> {
    let path = normalize(path);
    // Read first, so that a file that cannot be read is reported as such.
    if let Err(error) = front.ask(&Text(Source::Path(path.clone()))) {
        return Err(io_error(&error));
    }
    let name = file_name(&path);
    // A file the language has no extension for runs as a `.gcsl` file.
    let kind = front.env().options.kind_of(&name).unwrap_or(FileKind {
        extension: None,
        member: true,
    });
    let directory = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let Ok(top) = crate::units::find_top(front, &directory);
    let target = match top {
        Some(top) if kind.member => Target::Member { top, directory },
        module => Target::Alone { module },
    };
    Ok((path, target))
}

/// A whole module, loaded: its units, those of what it imports, and the
/// problems found loading them.
pub(crate) struct LoadedModule {
    pub(crate) modules: Modules,
    /// The units of the module's directories, the top first, then each
    /// level of directories below it in turn.
    pub(crate) units: Vec<UnitId>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// Every file loaded, in the order found.
    pub(crate) order: Vec<FileId>,
}

/// Loads every directory of the module whose top is the directory at
/// `top`, but not of a module nested inside it, and what they import. The
/// module's files are read and parsed first, all at once, as jobs that
/// `jobs` runs.
pub(crate) fn load_module(
    front: &Front,
    jobs: &dyn Jobs,
    top: &Path,
    whole_prelude: bool,
) -> LoadedModule {
    // Imported files from outside the module are parsed on this thread.
    let mut loader = Loader::new(front, &crate::Sequential);
    loader.whole_prelude = whole_prelude;
    let units = loader.load_directories(jobs, top);
    while let Some(unit) = loader.pending.pop() {
        loader.follow_imports(unit);
    }
    loader.load_prelude();
    loader.name_units();
    loader.share();
    loader.modules.set_order(loader.order.clone());
    LoadedModule {
        modules: loader.modules,
        units,
        diagnostics: loader.diagnostics,
        order: loader.order,
    }
}

impl<'a> Loader<'a> {
    /// A loader that has loaded nothing.
    fn new(front: &'a Front, jobs: &'a dyn Jobs) -> Self {
        let env = front.env();
        Self {
            front,
            jobs,
            host: &*env.host,
            options: &env.options,
            modules: Modules::new(),
            module_names: HashMap::new(),
            diagnostics: Vec::new(),
            dir_units: HashMap::new(),
            file_units: HashMap::new(),
            preludes: HashMap::new(),
            standard: HashMap::new(),
            reads: HashMap::new(),
            methods: HashSet::new(),
            unwalked: HashSet::new(),
            whole_prelude: false,
            info: Vec::new(),
            pending: Vec::new(),
            order: Vec::new(),
        }
    }

    /// The top of the module the directory at `path` is in: the nearest
    /// directory, at or above it, with a marker file.
    fn find_top(&self, path: &Path) -> Option<PathBuf> {
        let Ok(top) = crate::units::find_top(self.front, path);
        top
    }

    /// Reads, parses and adds each file of `files`, a path and what the
    /// file is, as jobs, leaving out those that cannot be read; with the
    /// path of each added.
    fn add_files(&mut self, files: &[(PathBuf, FileKind)]) -> (Vec<UnitFile>, Vec<PathBuf>) {
        let texts: Vec<Text> = files
            .iter()
            .map(|(path, _)| Text(Source::Path(path.clone())))
            .collect();
        let texts = self.front.ask_all(self.jobs, &texts);
        // Identifiers in the order the files are found, each followed by
        // its extension's prelude's the first time one is needed.
        let mut found = Vec::new();
        for ((path, kind), text) in files.iter().zip(texts) {
            if text.is_err() {
                continue;
            }
            let file = self.front.env().file(&Source::Path(path.clone()));
            let prelude = self.member_prelude(file, *kind);
            found.push((file, prelude, path.clone()));
        }
        let parses: Vec<Parsed> = found.iter().map(|(file, _, _)| Parsed(*file)).collect();
        let parses = self.front.ask_all(self.jobs, &parses);
        found
            .into_iter()
            .zip(parses)
            .map(|((file, prelude, path), parse)| {
                let unit_file = UnitFile {
                    file,
                    parse: (*parse).clone(),
                    prelude,
                };
                (unit_file, path)
            })
            .unzip()
    }

    /// A file's extension prelude comes immediately after the first
    /// member that needs it in diagnostic order, even when all the
    /// members have already been parsed.
    fn member_prelude(&mut self, file: FileId, kind: FileKind) -> Option<UnitId> {
        self.order.push(file);
        kind.extension.and_then(|index| self.prelude(index))
    }

    /// What `files`, a unit's files, declare: see [`Declared`].
    fn declared(&self, files: &[UnitFile]) -> Arc<Declarations> {
        self.front
            .ask(&Declared(files.iter().map(|file| file.file).collect()))
    }

    /// Gives each unit with an `export` what it shares, once every unit is
    /// loaded, so that every file has its identifier before a question
    /// looks for it: see [`Shared`]. A unit that exports nothing shares
    /// what it declares, which the checker has already.
    fn share(&mut self) {
        let ids: Vec<UnitId> = self.modules.units().map(|(id, _)| id).collect();
        for (id, info) in ids.into_iter().zip(&self.info) {
            let unit = self.modules.unit_mut(id);
            if unit
                .declarations
                .as_ref()
                .expect("the loader gives each unit what it declares")
                .exports()
            {
                unit.shared = Some(self.front.ask(&Shared(info.key.clone())));
            }
        }
    }

    fn name_units(&mut self) {
        let names: Vec<_> = self
            .modules
            .units()
            .zip(&self.info)
            .filter_map(|((id, _), info)| {
                let key = match &info.key {
                    UnitKey::Dir(_) => UnitKey::Dir(info.top.clone()?),
                    UnitKey::Prelude(index) => {
                        return Some((
                            id,
                            Arc::from(format!("prelude.{}", self.options.extensions[*index].name)),
                        ));
                    }
                    key => key.clone(),
                };
                Some((id, self.module_names.get(&key)?.as_ref()?.clone()))
            })
            .collect();
        for (id, name) in names {
            self.modules.set_module_name(id, name);
        }
    }

    /// Loads the prelude's module, once every other unit is loaded: the
    /// language's file, and each file of the library's
    /// ([`gcsl2_check::PRELUDE_LIBRARY`]) that a unit can use a name of,
    /// one that a unit's files read and that neither it nor a directory
    /// above it declares. So a program that never prints loads neither
    /// `print.gcsl` nor `io`, which it imports. A name read in a body that
    /// declares it itself still loads the file: that costs a load, never a
    /// different answer.
    ///
    /// A file that declares an `impl` of a public trait is always loaded:
    /// the trait means every `impl` of it. One whose `impl`s are inherent
    /// or of its own private traits ([`gcsl2_check::PreludeNames::by_need`])
    /// is loaded if the program's files read one of its methods' names
    /// after a dot, a name close enough to one to be offered for it as a
    /// typo, or declare a definition or a static value of one of those
    /// names, whose clash with the prelude's method is reported. What the
    /// prelude's own files read after a dot needs none that the program
    /// does not name a method of. So a method the program never names, and
    /// that the checker would never look up, is not loaded: see "Loading the
    /// method files by need" in `docs/design/prelude-and-statements.md`.
    ///
    /// Then what the prelude imports is loaded, as any unit's imports are.
    fn load_prelude(&mut self) {
        let library = library_names();
        let mut wanted: Vec<bool> = library
            .iter()
            .map(|file| self.whole_prelude || (file.names.declares_impl && !file.names.by_need))
            .collect();
        // A file loaded by need, for a method the program's files can use
        // or declare: one of a name they read after a dot or declare, or
        // close enough to one to be offered for it as a typo. A name that
        // is a method of the prelude's, as `map` is, is taken to be meant,
        // not a typo of `max`.
        let by_methods: Vec<bool> = library
            .iter()
            .map(|file| {
                let methods = file.names.methods;
                file.names.by_need
                    && (methods.iter().any(|method| self.methods.contains(*method))
                        || self.methods.iter().any(|name| {
                            !prelude_methods().contains(&**name)
                                && methods
                                    .iter()
                                    .any(|method| gcsl2_check::may_suggest(name, method))
                        }))
            })
            .collect();
        loop {
            let mut more = false;
            for (index, LibraryFile { public, .. }) in library.iter().enumerate() {
                if wanted[index] {
                    continue;
                }
                let by_units = by_methods[index]
                    || self.reads.iter().any(|(&unit, reads)| {
                        reads
                            .iter()
                            .any(|name| public.contains(name) && !self.declares_above(unit, name))
                    });
                // What the prelude's own files read after a dot needs no
                // file loaded by need that the program does not name a
                // method of: a test of `gcsl2-check` shows it
                // (`what_the_prelude_reads_after_a_dot_needs_no_file_loaded_by_need`).
                let by_library = library.iter().zip(&wanted).any(|(file, wanted)| {
                    *wanted && file.names.reads.iter().any(|name| public.contains(*name))
                });
                if by_units || by_library {
                    wanted[index] = true;
                    more = true;
                }
            }
            if !more {
                break;
            }
        }
        let mut sources = vec![(Source::Language, gcsl2_check::PRELUDE_FILE.names)];
        sources.extend(
            library
                .iter()
                .zip(&wanted)
                .filter(|(_, wanted)| **wanted)
                .map(|(file, _)| (Source::PreludeFile(file.name), file.names)),
        );
        let files: Vec<UnitFile> = sources
            .iter()
            .map(|(source, names)| {
                let file = self.front.env().file(source);
                if !names.imports {
                    self.unwalked.insert(file);
                }
                UnitFile {
                    file,
                    parse: (*self.front.ask(&Parsed(file))).clone(),
                    prelude: None,
                }
            })
            .collect();
        let count = files.len();
        let prelude_files: Vec<FileId> = files.iter().map(|file| file.file).collect();
        let declared: Vec<(FileId, &gcsl2_syntax::Parse)> =
            files.iter().map(|file| (file.file, &file.parse)).collect();
        let declarations = Arc::new(gcsl2_check::prelude_declarations(&declared));
        let unit = self.modules.add(Unit {
            name: "prelude".to_owned(),
            declarations: Some(declarations),
            files,
            parent: None,
            directory: false,
            shared: None,
        });
        self.modules.set_module_name(unit, Arc::from("prelude"));
        self.modules.set_prelude(unit);
        self.modules.set_prelude_suggestions(
            library
                .iter()
                .zip(&wanted)
                .filter(|(_, wanted)| !**wanted)
                .flat_map(|(file, _)| file.names.public.iter().copied()),
        );
        self.info.push(UnitInfo {
            key: UnitKey::Language,
            top: None,
            paths: vec![PathBuf::new(); count],
        });
        self.pending.push(unit);
        while let Some(unit) = self.pending.pop() {
            self.follow_imports(unit);
        }
        // The prelude's files come last, the language's first, then the
        // library's in their order: so they keep one order however their
        // files were numbered, which a session does as it first meets each.
        self.order.extend(prelude_files);
    }

    /// Whether unit `unit`, or a directory above it, declares `name`
    /// publicly.
    fn declares_above(&self, unit: UnitId, name: &str) -> bool {
        let mut at = Some(unit);
        while let Some(unit) = at {
            let unit = self.modules.unit(unit);
            if unit
                .declarations
                .as_ref()
                .is_some_and(|declarations| declarations.declares(name))
            {
                return true;
            }
            at = unit.parent;
        }
        false
    }

    fn load_standard(&mut self, name: &'static str) -> UnitId {
        if let Some(&unit) = self.standard.get(name) {
            return unit;
        }
        let unit = self.load_builtin(UnitKey::Standard(name), Source::Standard(name), name);
        self.modules.add_standard_module(unit);
        self.standard.insert(name, unit);
        unit
    }

    fn load_builtin(&mut self, key: UnitKey, source: Source, name: &str) -> UnitId {
        let file = self.front.env().file(&source);
        let parse = self.front.ask(&Parsed(file));
        let files = vec![UnitFile {
            file,
            parse: (*parse).clone(),
            prelude: None,
        }];
        let unit = self.modules.add(Unit {
            name: name.to_owned(),
            declarations: Some(self.declared(&files)),
            files,
            parent: None,
            directory: key.is_dir(),
            shared: None,
        });
        self.modules.set_module_name(unit, Arc::from(name));
        self.info.push(UnitInfo {
            key,
            top: None,
            paths: vec![PathBuf::new()],
        });
        self.pending.push(unit);
        unit
    }

    /// The unit holding the prelude of the extension at `index` of the
    /// options, if it has one.
    fn prelude(&mut self, index: usize) -> Option<UnitId> {
        if let Some(unit) = self.preludes.get(&index) {
            return Some(*unit);
        }
        let extension = &self.options.extensions[index];
        extension.prelude.as_ref()?;
        let name = format!("<prelude of .{}>", extension.name);
        let file = self.front.env().file(&Source::Prelude(index));
        self.order.push(file);
        let parse = self.front.ask(&Parsed(file));
        let files = vec![UnitFile {
            file,
            parse: (*parse).clone(),
            prelude: None,
        }];
        let unit = self.modules.add(Unit {
            name,
            declarations: Some(self.declared(&files)),
            files,
            parent: None,
            directory: false,
            shared: None,
        });
        self.info.push(UnitInfo {
            key: UnitKey::Prelude(index),
            top: None,
            paths: vec![PathBuf::new()],
        });
        self.preludes.insert(index, unit);
        self.pending.push(unit);
        Some(unit)
    }

    /// The unit of the file at `path`, standing alone, loading it if it is
    /// not loaded. Its unquoted paths start at `top`.
    fn load_alone(&mut self, path: &Path, top: Option<PathBuf>) -> UnitId {
        if let Some(unit) = self.file_units.get(path) {
            return *unit;
        }
        let name = file_name(path);
        let kind = self.options.kind_of(&name).unwrap_or(FileKind {
            extension: None,
            member: false,
        });
        let (files, _) = self.add_files(&[(path.to_path_buf(), kind)]);
        let unit = self.modules.add(Unit {
            name: self.host.display(path),
            declarations: Some(self.declared(&files)),
            files,
            parent: None,
            directory: false,
            shared: None,
        });
        self.info.push(UnitInfo {
            key: UnitKey::Alone(path.to_path_buf()),
            top,
            paths: vec![path.to_path_buf()],
        });
        self.file_units.insert(path.to_path_buf(), unit);
        self.pending.push(unit);
        unit
    }

    /// The unit of the directory at `path`, a directory of a module,
    /// loading it, and the directories above it, if they are not loaded.
    fn load_dir(&mut self, path: &Path) -> UnitId {
        if let Some(unit) = self.dir_units.get(path) {
            return *unit;
        }
        let dir = self.front.ask(&DirUnit(path.to_path_buf()));
        let parent = dir.parent.as_deref().map(|parent| self.load_dir(parent));
        let (files, paths) = self.add_files(&dir.members);
        self.add_directory(path, &dir, parent, files, paths)
    }

    /// Read and parse the whole module in two batches. Keep each
    /// directory's range so we can use the answers directly, including
    /// where an unreadable file left a gap.
    fn load_directories(&mut self, jobs: &dyn Jobs, top: &Path) -> Vec<UnitId> {
        let paths = crate::files::module_dirs(self.front, jobs, top);
        let mut dirs = Vec::with_capacity(paths.len());
        let mut texts = Vec::new();
        for path in paths {
            let dir = self.front.ask(&DirUnit(path.clone()));
            let start = texts.len();
            texts.extend(
                dir.members
                    .iter()
                    .map(|(file, _)| Text(Source::Path(file.clone()))),
            );
            dirs.push((path, dir, start..texts.len()));
        }
        // Assign identifiers in discovery order before starting the
        // parse jobs, independent of which worker runs first.
        let read = self.front.ask_all(jobs, &texts);
        let mut parses = Vec::new();
        let slots: Vec<_> = texts
            .into_iter()
            .zip(read)
            .map(|(text, result)| {
                result.ok().map(|_| {
                    let index = parses.len();
                    parses.push(Parsed(self.front.env().file(&text.0)));
                    index
                })
            })
            .collect();
        let parsed = self.front.ask_all(jobs, &parses);
        let mut units = Vec::with_capacity(dirs.len());
        for (path, dir, range) in dirs {
            if let Some(unit) = self.dir_units.get(&path) {
                units.push(*unit);
                continue;
            }
            let parent = dir.parent.as_deref().map(|parent| self.load_dir(parent));
            let mut files = Vec::new();
            let mut paths = Vec::new();
            for ((path, kind), &slot) in dir.members.iter().zip(&slots[range]) {
                let Some(index) = slot else { continue };
                let file = parses[index].0;
                let prelude = self.member_prelude(file, *kind);
                let parse = (*parsed[index]).clone();
                files.push(UnitFile {
                    file,
                    parse,
                    prelude,
                });
                paths.push(path.clone());
            }
            units.push(self.add_directory(&path, &dir, parent, files, paths));
        }
        units
    }

    fn add_directory(
        &mut self,
        path: &Path,
        dir: &DirInfo,
        parent: Option<UnitId>,
        files: Vec<UnitFile>,
        paths: Vec<PathBuf>,
    ) -> UnitId {
        if dir.markers.len() > 1 {
            self.report_markers(&files, &paths, &dir.markers);
        }
        let unit = self.modules.add(Unit {
            name: dir.name.clone(),
            declarations: Some(self.declared(&files)),
            files,
            parent,
            directory: true,
            shared: None,
        });
        self.info.push(UnitInfo {
            key: UnitKey::Dir(path.to_path_buf()),
            top: dir.top.clone(),
            paths,
        });
        self.dir_units.insert(path.to_path_buf(), unit);
        self.pending.push(unit);
        unit
    }

    /// Reports a directory with more than one marker file.
    fn report_markers(&mut self, files: &[UnitFile], paths: &[PathBuf], markers: &[String]) {
        let at = |name: &String| {
            paths
                .iter()
                .position(|path| file_name(path) == *name)
                .map(|index| Span::new(files[index].file, TextRange::default()))
        };
        let (Some(first), Some(second)) = (at(&markers[0]), at(&markers[1])) else {
            return;
        };
        self.diagnostics.push(
            Diagnostic::error("this directory has more than one marker file", second)
                .with_primary_label(format!("`{}` is a marker file", markers[1]))
                .with_label(first, format!("so is `{}`", markers[0]))
                .with_note("a module's top directory holds one marker file, named `mod` or `MOD`")
                .with_help("merge them into one file"),
        );
    }

    /// Follows the imports in unit `unit`'s files, loading what each
    /// leads to.
    fn follow_imports(&mut self, unit: UnitId) {
        let files: Vec<(UnitFile, PathBuf)> = self
            .modules
            .unit(unit)
            .files
            .iter()
            .cloned()
            .zip(self.info[unit.index()].paths.clone())
            .collect();
        let mut reads = self.reads.remove(&unit).unwrap_or_default();
        let mut methods = std::mem::take(&mut self.methods);
        // Only names the prelude's library declares can decide anything.
        let library = (!self.whole_prelude).then(library_declared);
        for (file, file_path) in files {
            // A file of the prelude that imports nothing: what it reads
            // decides nothing, and walking it would cost a walk of its
            // whole text in every process.
            if self.unwalked.contains(&file.file) {
                continue;
            }
            if let Some(library) = library {
                library_uses(
                    GreenRef::of(&file.parse.syntax()),
                    library,
                    &mut reads,
                    &mut methods,
                );
            }
            for import in file.parse.imports() {
                let Some(path) = import.path() else {
                    continue;
                };
                let span = Span::new(file.file, path.syntax().text_range());
                if let Some(target) = self.resolve(unit, &file_path, &import, &path, span) {
                    self.modules.set_target(span, target);
                }
            }
        }
        self.reads.insert(unit, reads);
        self.methods = methods;
    }

    /// The unit that `path`, written at `span` in the file at `file_path`
    /// of unit `unit`, leads to, loading it. If there is no target,
    /// report why or leave the report with its binding for the checker.
    fn resolve(
        &mut self,
        unit: UnitId,
        file_path: &Path,
        import: &Import,
        path: &ImportPath,
        span: Span,
    ) -> Option<UnitId> {
        let spec = match ImportSpec::of(path) {
            Ok(spec) => spec?,
            Err(interpolation) => {
                self.diagnostics.push(
                    Diagnostic::error(
                        "a path cannot interpolate",
                        Span::new(span.file, interpolation),
                    )
                    .with_note("what an import leads to is found before the program runs"),
                );
                return None;
            }
        };
        let target = self.front.ask(&ImportTarget::new(
            self.info[unit.index()].top.clone(),
            file_path,
            spec.clone(),
        ));
        let target = match target {
            Ok(target) => target,
            Err(error) => {
                let diagnostic = import_error(&error, spec.text(), span);
                // Invalid paths, broken module layouts and conflicting
                // host mappings are errors in their own right.
                let report = match error {
                    ImportError::NoSuchModule
                    | ImportError::ModuleNoDir { .. }
                    | ImportError::NoFileOrDir
                    | ImportError::NoDir { .. } => {
                        self.modules.defer_missing_import(import, path, diagnostic)
                    }
                    _ => Some(diagnostic),
                };
                if let Some(report) = report {
                    self.diagnostics.push(report);
                }
                return None;
            }
        };
        if let ImportSpec::Quoted(name) = &spec {
            let (key, name) = match &target.module {
                Some((top, name)) => (UnitKey::Dir(top.clone()), name),
                None => {
                    let key = match &target.key {
                        UnitKey::Dir(dir) => UnitKey::Dir(self.find_top(dir)?),
                        key => key.clone(),
                    };
                    (key, name)
                }
            };
            self.module_names
                .entry(key)
                .or_insert_with(|| Some(name.as_str().into()));
        }
        if let Some(name) = target.replacement {
            let (top, _) = target
                .module
                .as_ref()
                .expect("a replacement is a named module");
            let actual = self.load_dir(top);
            let standard = self.load_standard(name);
            self.modules.set_standard_replacement(standard, actual);
        }
        match target.key {
            UnitKey::Dir(dir) => Some(self.load_dir(&dir)),
            UnitKey::Alone(path) => {
                let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                let top = self.find_top(&dir);
                Some(self.load_alone(&path, top))
            }
            UnitKey::Standard(name) => Some(self.load_standard(name)),
            UnitKey::Prelude(_) | UnitKey::Language => {
                unreachable!("an import's path leads to no prelude")
            }
        }
    }
}

/// The report of `error`, for the import path `text` written at `span`.
fn import_error(error: &ImportError, text: &str, span: Span) -> Diagnostic {
    match error {
        ImportError::StandardCollision { name, found } => Diagnostic::error(
            format!("the host's module `{name}` conflicts with a standard module"), span,
        ).with_note(format!("the host maps `{name}` to `{found}`"))
            .with_help("declare a standard module replacement to use that module"),
        ImportError::NoModule => Diagnostic::error("this file is in no module, so it cannot name one of its directories", span)
            .with_note("an unquoted path starts at the top of the importing file's module, the directory with its `mod.gcsl`")
            .with_help("to name a place relative to this file, quote it, as in `\"./util.gcsl\"`"),
        ImportError::Many => Diagnostic::error(
            "importing many directories at once is not available yet",
            span,
        )
        .with_note("a path names one directory"),
        ImportError::Dotted { fixed } => Diagnostic::error(
            format!("there is no directory `{text}` in this module"),
            span,
        )
        .with_note("a path's directories are separated by `/`; a dot is part of a directory's name")
        .with_suggestion(format!("to name `{fixed}`, use `/`"), span, fixed.clone()),
        ImportError::NoDir { missing, top } => Diagnostic::error(
            format!("there is no directory `{missing}` in this module"),
            span,
        )
        .with_note(format!(
            "an unquoted path starts at the top of the module, `{top}`"
        )),
        ImportError::NoFileOrDir => Diagnostic::error(
            format!("there is no file or directory `{text}`"),
            span,
        ),
        ImportError::NotInModule => Diagnostic::error(format!("`{text}` is in no module"), span)
            .with_note("neither it nor any directory above it has a marker file, such as `mod.gcsl`")
            .with_help("to make it a module, add a `mod.gcsl` to it, which can be empty"),
        ImportError::NoMarker { name, found } => {
            Diagnostic::error(format!("the module `{name}` has no marker file"), span).with_note(
                format!("it was found at `{found}`, which holds no `mod.gcsl`"),
            )
        }
        ImportError::ModuleNoDir { name, missing } => Diagnostic::error(
            format!("the module `{name}` has no directory `{missing}`"),
            span,
        ),
        ImportError::NoSuchModule => Diagnostic::error(format!("there is no module named `{text}`"), span)
            .with_note("a quoted path that does not start with `./` or `../` names a module, which the host finds"),
    }
}

/// Read the names that determine which library files can be needed.
/// The sets do not depend on traversal order. Walk the borrowed green
/// children directly so checking a file needs no syntax cursor for
/// every expression in every function.
fn library_uses(
    root: GreenRef<'_>,
    library: &HashSet<Arc<str>>,
    reads: &mut HashSet<Arc<str>>,
    methods: &mut HashSet<Arc<str>>,
) {
    let mut pending = vec![root];
    while let Some(parent) = pending.pop() {
        // A matching definition can clash with a library method.
        // Count even local declarations, as a conservative overestimate.
        let mut declaration = matches!(
            parent.kind(),
            SyntaxKind::FnDef | SyntaxKind::KindedDef | SyntaxKind::StaticValue
        );
        for (node, field) in parent.children_with_field_names() {
            match node.kind() {
                SyntaxKind::NameRef if !field => {
                    if let Some(name) = node.name()
                        && let Some(public) = library.get(name)
                        && !reads.contains(name)
                    {
                        reads.insert(public.clone());
                    }
                }
                SyntaxKind::Name if !declaration => {}
                SyntaxKind::Name | SyntaxKind::NameRef => {
                    if !field {
                        declaration = false;
                    }
                    if let Some(name) = node.name()
                        && !methods.contains(name)
                    {
                        methods.insert(Arc::from(name));
                    }
                }
                _ => pending.push(node),
            }
        }
    }
}

/// Every name the prelude's library files declare publicly.
fn library_declared() -> &'static HashSet<Arc<str>> {
    static NAMES: std::sync::OnceLock<HashSet<Arc<str>>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        library_names()
            .iter()
            .flat_map(|file| file.public.iter().cloned())
            .collect()
    })
}

/// The names of the members of every `impl` of every file of the prelude.
fn prelude_methods() -> &'static HashSet<&'static str> {
    static NAMES: std::sync::OnceLock<HashSet<&'static str>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        std::iter::once(&gcsl2_check::PRELUDE_FILE)
            .chain(gcsl2_check::PRELUDE_LIBRARY)
            .flat_map(|file| file.names.methods.iter().copied())
            .collect()
    })
}

/// A file of the prelude's library, by name, with what decides whether a
/// program loads it.
struct LibraryFile {
    name: &'static str,
    /// The names it declares publicly, to look in.
    public: HashSet<Arc<str>>,
    /// What it declares and reads, as found when `gcsl2` was built. A file
    /// that declares an `impl` of a public trait, whose methods a program
    /// can use without naming anything the file declares, is always
    /// loaded; one loaded by need, when the program names its methods.
    names: gcsl2_check::PreludeNames,
}

/// For each file of the prelude's library, what decides whether a program
/// loads it, as found from its tree when `gcsl2` was built, so that no
/// process parses or walks the library to decide: see
/// [`Loader::load_prelude`].
fn library_names() -> &'static [LibraryFile] {
    static NAMES: std::sync::OnceLock<Vec<LibraryFile>> = std::sync::OnceLock::new();
    NAMES.get_or_init(|| {
        gcsl2_check::PRELUDE_LIBRARY
            .iter()
            .map(|prelude| LibraryFile {
                name: prelude.name,
                public: prelude
                    .names
                    .public
                    .iter()
                    .map(|&name| name.into())
                    .collect(),
                names: prelude.names,
            })
            .collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gcsl2_syntax::ast::{Name, is_field_name};

    #[test]
    fn module_batches_align_unreadable_members_and_extension_preludes() {
        use crate::files::Env;
        use crate::{Extension, MemoryHost, SourceMap};

        struct Reverse;
        impl Jobs for Reverse {
            fn run(&self, count: usize, job: &(dyn Fn(usize) + Sync)) {
                for index in (0..count).rev() {
                    job(index);
                }
            }
        }
        let host = MemoryHost::new()
            .with_file("/m/MOD.jig", "a = step(1)")
            .with_file("/m/mod.gcsl", "b = 2")
            .with_file("/m/broken.gcsl", "")
            .with_file("/m/last.gcsl", "c = b")
            .with_file("/m/sub/broken.jig", "")
            .with_file("/m/sub/next.jig", "d = step(c)");
        let options = Options::new().with_extension(Extension {
            name: "jig".into(),
            prelude: Some("fn step(x: Int) { x + 1 }".into()),
            member: true,
        });
        let mut front = Front::new(Env::new(Arc::new(host), options, &SourceMap::new()));
        for path in ["/m/broken.gcsl", "/m/sub/broken.jig"] {
            front.set(
                &Text(Source::Path(path.into())),
                Err(Arc::new(std::io::ErrorKind::PermissionDenied.into())),
            );
        }
        let loaded = load_module(&front, &Reverse, Path::new("/m"), false);
        let id = |path: &str| front.env().found_file(&Source::Path(path.into()));
        let first = id("/m/MOD.jig");
        let second = id("/m/mod.gcsl");
        let last = id("/m/last.gcsl");
        let next = id("/m/sub/next.jig");
        let prelude = front.env().found_file(&Source::Prelude(0));
        // All readable members receive IDs first, but the prelude's
        // diagnostics still follow its first user.
        assert!(first < second && second < last && last < next && next < prelude);
        assert_eq!(&loaded.order[..5], &[first, prelude, second, last, next]);
        let top = loaded.modules.unit(loaded.units[0]);
        let child = loaded.modules.unit(loaded.units[1]);
        assert_eq!(child.parent, Some(loaded.units[0]));
        assert_eq!(top.files[2].parse.syntax().text().to_string(), "c = b");
        assert_eq!(
            child.files[0].parse.syntax().text().to_string(),
            "d = step(c)"
        );
        assert_eq!(top.files[2].prelude, None);
        assert_eq!(child.files[0].prelude, loaded.modules.unit_of(prelude));
        assert_eq!(loaded.diagnostics.len(), 1);
        assert_eq!(loaded.diagnostics[0].primary.span.file, second);
        assert_eq!(loaded.diagnostics[0].secondary[0].span.file, first);

        // A member that becomes readable later gets a new ID but still
        // belongs before the other members of that directory.
        let recovered = Source::Path("/m/sub/broken.jig".into());
        front.set(&Text(recovered.clone()), Ok("v = step(3)".into()));
        let loaded = load_module(&front, &Reverse, Path::new("/m"), false);
        let child = loaded.modules.unit(loaded.units[1]);
        assert_eq!(child.files[0].file, front.env().found_file(&recovered));
        assert_eq!(child.files[1].file, next);
        assert_eq!(child.files[0].prelude, child.files[1].prelude);
    }

    #[test]
    fn library_selection_matches_reading_names_from_syntax_nodes() {
        let examples = [
            "print.print; x?.eprint; x.$print; x.`quoted method`",
            "fn tools.print(v) { v }\nfn `quoted`() { print(0) }",
            "fn bad(x) { x. }\nfn another() { a?.; x.`unclosed",
        ];
        for text in examples.into_iter().chain(
            std::iter::once(&gcsl2_check::PRELUDE_FILE)
                .chain(gcsl2_check::PRELUDE_LIBRARY)
                .map(|file| file.text),
        ) {
            let root = gcsl2_syntax::parse(FileId::from_index(0), text).syntax();
            let public = library_declared();
            let mut expected_reads = HashSet::new();
            let mut expected_methods = HashSet::new();
            for node in root.descendants() {
                match node.kind() {
                    SyntaxKind::NameRef => {
                        if let Some(token) = node.first_token().filter(|t| t.kind().is_name())
                            && let Ok(name) = gcsl2_syntax::name::text(token.kind(), token.text())
                        {
                            if is_field_name(&node) {
                                expected_methods.insert(Arc::<str>::from(name));
                            } else if public.contains(name) {
                                expected_reads.insert(Arc::<str>::from(name));
                            }
                        }
                    }
                    SyntaxKind::FnDef | SyntaxKind::KindedDef | SyntaxKind::StaticValue => {
                        if let Some(name) = node
                            .children()
                            .find_map(Name::cast)
                            .and_then(|name| name.text())
                        {
                            expected_methods.insert(name.into());
                        }
                    }
                    _ => {}
                }
            }
            let (mut reads, mut methods) = (HashSet::new(), HashSet::new());
            library_uses(GreenRef::of(&root), public, &mut reads, &mut methods);
            assert_eq!(reads, expected_reads);
            assert_eq!(methods, expected_methods);
        }
    }
}
