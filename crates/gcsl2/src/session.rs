//! A reusable analysis session, for a tool that keeps a module open: see
//! [`Session`].
//!
//! A session keeps one engine of questions (see [`gcsl2_engine`]) for as
//! long as it lives, so that the answers each request leaves are there for
//! the next. A tool tells it of each edit: the unsaved text of a file open
//! in an editor, given or taken back ([`Session::set_text`],
//! [`Session::clear_text`]), and a path on disk that changed, was made or
//! was removed ([`Session::disk_changed`]). Each is a change to an input of
//! the engine, which invalidates only what depended on it, and the next
//! request finds again only that.
//!
//! The session reads files through its host as the one-shot functions do,
//! but under the text of each file a tool has given, which hides the file
//! on disk, or adds it if there is none. It records each path it has read,
//! so that a change on disk at a path, or below it, invalidates exactly
//! what was read there, and the listings of the directories above it.
//!
//! The one-shot functions, such as [`check_module`](crate::check_module),
//! are a session used once.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io;
use std::ops::Bound;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use gcsl2_check::facts::ProgramFacts;
use gcsl2_diagnostics::{Diagnostic, FileId, SourceMap};
use gcsl2_engine::Jobs;

use crate::files::{self, Entries, Env, Front, Phases, Source, Text};
use crate::host::{DirEntry, Files, Options, children, normalize};
use crate::units::{FindModule, ReplaceStandard};
use crate::{Analysis, CheckedFile, CheckedModule, Target, checked, load};

/// All three check the same entry file and reachable units. Only a run
/// needs executable fragments and a linked program.
#[derive(Clone, Copy)]
pub(crate) enum FileRequest<'a> {
    Run(Option<&'a str>),
    Check,
    Analyze,
}

/// A module, or a file, kept open by a tool: an engine of questions that
/// lives as long as the session, told of each edit, and asked again after
/// it. Use [`Self::set_text`] for open buffers and [`Self::disk_changed`]
/// for changes on disk.
///
/// After any edits, each request gives exactly what the matching one-shot
/// function gives for the same files: the same diagnostics, in the same
/// order, and the same analysis, its symbols numbered the same. Only the
/// [`FileId`]s differ: a file keeps the one it was first given for as long
/// as the session lives, whatever is edited, where a one-shot function
/// numbers files in the order it finds them. Nothing a request gives
/// depends on those numbers: where it chooses between places in different
/// files, or puts them in order, it follows the order the request found
/// its files in. A [`SymbolId`](crate::SymbolId) means something only
/// within one [`Analysis`].
///
/// # Threads
///
/// The language starts no thread: each request runs on the calling thread
/// and the threads of the [`Jobs`] it is given. A session is [`Send`] and
/// [`Sync`]. Edits and requests take it mutably, so they happen one at a
/// time; [`classify`](Self::classify), [`sources`](Self::sources) and
/// [`file`](Self::file) take it shared, and may be called at the same time
/// as each other, on any threads. What a request gives holds nothing of
/// the session: a tool can go on answering queries from an
/// [`Arc<Analysis>`], with the [`Arc<SourceMap>`] of the same request, on
/// other threads while the session makes the next.
pub struct Session {
    front: Front,
    /// The host the engine reads through, which the engine holds too.
    overlay: Arc<Overlay>,
    /// Every file the session has found, as the last request read them.
    sources: Arc<SourceMap>,
    /// At most one completed analysis. The session options and host are
    /// fixed, and editing any input advances the engine revision.
    last_analysis: Option<Snapshot>,
    /// The most recent full module analysis. Reused bodies and their
    /// type owners always come from this one basis, never a chain.
    baseline: Option<ModuleBaseline>,
}

struct ModuleBaseline {
    snapshot: Arc<gcsl2_check::Baseline>,
    /// A check with diagnostics can still supply definition answers,
    /// but cannot supply reusable statement facts.
    had_diagnostics: bool,
}

struct Snapshot {
    path: PathBuf,
    /// A module's directory units, as opposed to a file analysis.
    units: Option<Vec<gcsl2_check::UnitId>>,
    revision: u64,
    analysis: Arc<Analysis>,
}

impl Session {
    /// A session over the files of `host`, with `options`, which has read
    /// nothing yet.
    pub fn new(host: Arc<dyn Files>, options: &Options) -> Self {
        let overlay = Arc::new(Overlay::new(host, true));
        let env = Env::new(overlay.clone(), options.clone(), &SourceMap::new());
        Self {
            front: Front::new(env),
            overlay,
            sources: Arc::new(SourceMap::new()),
            last_analysis: None,
            baseline: None,
        }
    }

    /// A session to be used once, by a one-shot function, whose files are
    /// to be added to `sources`, after those it holds: it records nothing
    /// for edits, since it is told of none.
    pub(crate) fn once(host: Arc<dyn Files>, options: &Options, sources: &SourceMap) -> Self {
        Self::one_request(host, options, sources, crate::program::RunMode::Host)
    }

    pub(crate) fn one_request(
        host: Arc<dyn Files>,
        options: &Options,
        sources: &SourceMap,
        mode: crate::program::RunMode,
    ) -> Self {
        let overlay = Arc::new(Overlay::new(host, false));
        let mut env = Env::new(overlay.clone(), options.clone(), sources);
        env.mode = mode;
        Self {
            front: Front::new(env),
            overlay,
            sources: Arc::new(SourceMap::new()),
            last_analysis: None,
            baseline: None,
        }
    }

    /// Gives `text` as the contents of the file at `path`, as for a file
    /// open in an editor with unsaved text: it is read in place of what is
    /// on disk until [`clear_text`](Self::clear_text), and is a file of its
    /// directory even if there is none on disk.
    pub fn set_text(&mut self, path: &Path, text: impl Into<Arc<str>>) {
        let path = normalize(path);
        self.front
            .env()
            .buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&path);
        self.install_text(path, text.into());
    }

    /// Like [Self::set_text], sharing syntax with the caller and other sessions.
    pub fn set_buffer(&mut self, path: &Path, buffer: gcsl2_syntax::SharedParse) {
        let path = normalize(path);
        let text = buffer.text().clone();
        self.front
            .env()
            .buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(path.clone(), buffer);
        self.install_text(path, text);
    }

    fn install_text(&mut self, path: PathBuf, text: Arc<str>) {
        let added = self.overlay.texts().insert(path.clone(), text.clone());
        self.front.set(&Text(Source::Path(path.clone())), Ok(text));
        // A file that was not given before may not be on disk, and is now
        // in its directory's listing.
        if added.is_none() {
            self.invalidate_dirs_above(&path);
        }
    }

    /// Takes back the text given for the file at `path`, so that it is read
    /// from disk again, as when an editor closes it unsaved.
    pub fn clear_text(&mut self, path: &Path) {
        let path = normalize(path);
        self.front
            .env()
            .buffers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&path);
        if self.overlay.texts().remove(&path).is_none() {
            return;
        }
        self.front.invalidate(&Text(Source::Path(path.clone())));
        self.invalidate_dirs_above(&path);
    }

    /// Says that the file or directory at `path` on disk changed, was made
    /// or was removed: what was read at it, or below it, is read again
    /// when next needed, as are the listings of the directories above it,
    /// and where the host finds modules. The session does not watch the
    /// disk: a tool tells it. A file whose text a tool has given is read
    /// from that text until it is cleared.
    pub fn disk_changed(&mut self, path: &Path) {
        let path = normalize(path);
        let (files, dirs) = {
            let read = self.overlay.read();
            let texts = self.overlay.texts();
            let files: Vec<PathBuf> = under(&read.files, &path)
                .filter(|file| !texts.contains_key(*file))
                .cloned()
                .collect();
            let dirs: Vec<PathBuf> = under(&read.dirs, &path).cloned().collect();
            (files, dirs)
        };
        for file in files {
            self.front.invalidate(&Text(Source::Path(file)));
        }
        for dir in dirs {
            self.front.invalidate(&Entries(dir));
        }
        self.invalidate_dirs_above(&path);
        self.front.invalidate_all::<FindModule>();
        self.front.invalidate_all::<ReplaceStandard>();
    }

    /// Invalidates the listing of each directory above `path` that has
    /// been read, whose entries a file or directory made or removed at
    /// `path` changes, or the directories leading to it.
    fn invalidate_dirs_above(&mut self, path: &Path) {
        let dirs: Vec<PathBuf> = {
            let read = self.overlay.read();
            path.ancestors()
                .skip(1)
                .filter(|dir| read.dirs.contains(*dir))
                .map(Path::to_path_buf)
                .collect()
        };
        for dir in dirs {
            self.front.invalidate(&Entries(dir));
        }
    }

    /// What the file at `path` is to a run of it, as
    /// [`classify`](crate::classify) gives.
    ///
    /// # Errors
    ///
    /// If the file at `path` cannot be read.
    pub fn classify(&self, path: &Path) -> io::Result<Target> {
        let (_, target) = load::classify(&self.front, path)?;
        Ok(target)
    }

    /// Parses the module at `path` as [`crate::parse_module`] does, including
    /// unsaved files and directories. The file identifiers refer to the
    /// [sources](Self::sources) of this request.
    ///
    /// # Errors
    ///
    /// If `path` is in no module.
    pub fn parse_module(
        &mut self,
        jobs: &dyn Jobs,
        path: &Path,
    ) -> io::Result<crate::ParsedModule> {
        let module = crate::parse_module_in(&self.front, jobs, path)?;
        self.sources = Arc::new(self.snapshot());
        Ok(module)
    }

    /// Checks every file of the module that the directory or file at
    /// `path` is in, as [`check_module`](crate::check_module) does, as jobs
    /// that `jobs` runs.
    ///
    /// # Errors
    ///
    /// If `path` is in no module.
    pub fn check_module(&mut self, jobs: &dyn Jobs, path: &Path) -> io::Result<CheckedModule> {
        let checked = self.module_checked(jobs, path, false);
        self.sources = Arc::new(self.snapshot());
        checked.map(|(checked, _)| checked)
    }

    /// Checks the program that running `path` would load, as
    /// [`check_file`](crate::check_file) does, as jobs that `jobs` runs.
    ///
    /// # Errors
    ///
    /// If the file at `path` cannot be read.
    pub fn check_file(&mut self, jobs: &dyn Jobs, path: &Path) -> io::Result<CheckedFile> {
        let checked = self.file_checked(jobs, path, FileRequest::Check);
        self.sources = Arc::new(self.snapshot());
        let checked = checked?;
        Ok(CheckedFile {
            path: checked.path,
            diagnostics: checked.diagnostics,
        })
    }

    /// Checks every file of the module that the directory or file at
    /// `path` is in, keeping what checking learned, as
    /// [`analyze_module`](crate::analyze_module) does, as jobs that `jobs`
    /// runs.
    ///
    /// # Errors
    ///
    /// If `path` is in no module.
    pub fn analyze_module(&mut self, jobs: &dyn Jobs, path: &Path) -> io::Result<Arc<Analysis>> {
        if let Some(answer) = self.cached(path, true) {
            return Ok(answer);
        }
        let phases = Phases::start();
        let top = match crate::module_top(&self.front, path) {
            Ok(top) => top,
            Err(error) => {
                self.last_analysis = None;
                self.sources = Arc::new(self.snapshot());
                return Err(error);
            }
        };
        let loaded = load::load_module(&self.front, jobs, &top, true);
        // An edit may have touched only files outside this module. Check
        // the loaded trees and import decisions, not just the set of paths.
        // Rebuild the source map even on a hit: it includes retired files.
        if let Some(last) = self.last_analysis.take()
            && last.path == path
            && last.units.as_ref() == Some(&loaded.units)
            && last.analysis.diagnostics.is_empty()
            && loaded.diagnostics.is_empty()
            && let Some(program) = self.front.ask(&checked::Program)
            && program.analyze
            && !program.link
            && program.modules.same(&loaded.modules)
        {
            self.sources = Arc::new(self.snapshot());
            return Ok(self.remember(path, last.units, last.analysis));
        }
        let units = loaded.units.clone();
        let (checked, facts) = self.check_module_loaded(jobs, top, loaded, true, phases);
        let mut phases = Phases::start();
        self.sources = Arc::new(self.snapshot());
        phases.end(self.front.env(), "source map");
        // A module with no files supplies no Program input. Its empty
        // analysis must never be associated with a prior program.
        let populated = facts.is_some();
        let analysis = Arc::new(Analysis::new(checked.diagnostics, facts, &self.sources));
        phases.end(self.front.env(), "merging facts");
        if populated {
            Ok(self.remember(path, Some(units), analysis))
        } else {
            self.baseline = None;
            Ok(analysis)
        }
    }

    /// Checks the program that running `path` would load, keeping what
    /// checking learned, as [`analyze_file`](crate::analyze_file) does,
    /// as jobs that `jobs` runs.
    ///
    /// # Errors
    ///
    /// If the file at `path` cannot be read.
    pub fn analyze_file(&mut self, jobs: &dyn Jobs, path: &Path) -> io::Result<Arc<Analysis>> {
        if let Some(answer) = self.cached(path, false) {
            return Ok(answer);
        }
        let checked = self.file_checked(jobs, path, FileRequest::Analyze);
        self.sources = Arc::new(self.snapshot());
        let checked = checked?;
        let analysis = Arc::new(Analysis::new(
            checked.diagnostics,
            checked.facts,
            &self.sources,
        ));
        Ok(self.remember(path, None, analysis))
    }

    fn cached(&self, path: &Path, module: bool) -> Option<Arc<Analysis>> {
        let last = self.last_analysis.as_ref()?;
        if last.revision == self.front.revision()
            && last.units.is_some() == module
            && last.path == path
            && self.sources.len() == self.front.env().file_count()
        {
            return Some(last.analysis.clone());
        }
        None
    }

    fn remember(
        &mut self,
        path: &Path,
        units: Option<Vec<gcsl2_check::UnitId>>,
        analysis: Arc<Analysis>,
    ) -> Arc<Analysis> {
        self.last_analysis = Some(Snapshot {
            path: path.to_owned(),
            units,
            revision: self.front.revision(),
            analysis: analysis.clone(),
        });
        analysis
    }

    /// Every file the session has found, each by its [`FileId`], with its
    /// text as the last request read it: the places of what that request
    /// gave are in these. A file found once and since removed is there
    /// still, empty.
    pub fn sources(&self) -> Arc<SourceMap> {
        self.sources.clone()
    }

    /// The identifier of the file at `path`, if a request has found it.
    pub fn file(&self, path: &Path) -> Option<FileId> {
        self.front.env().known_file(&Source::Path(normalize(path)))
    }

    /// How many computations of each kind of question the session has
    /// begun since this was last asked, those cut short included, by the
    /// question's name: to measure what a request computes again after an
    /// edit. Only with the `count-computations` feature.
    #[cfg(any(test, feature = "count-computations"))]
    pub fn computations(&self) -> BTreeMap<&'static str, usize> {
        let mut counts = std::mem::take(
            &mut *self
                .front
                .env()
                .computed
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let restarts = self.front.take_restarts();
        if restarts > 0 {
            counts.insert("(restarts)", restarts);
        }
        counts
    }

    /// How long each phase of each request since this was last asked took,
    /// in order: loading the program, declaring it, the definitions'
    /// answers, verified or computed, the top-level statements, letting go
    /// of what the request declared, and, for an analysis, the source map
    /// and merging the facts. If an edit requires a full check after all,
    /// the statements phase includes the deferred definition jobs.
    /// Only with the `count-computations` feature.
    #[cfg(feature = "count-computations")]
    pub fn phases(&self) -> Vec<(&'static str, std::time::Duration)> {
        std::mem::take(
            &mut *self
                .front
                .env()
                .phases
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        )
    }

    /// What the top-level definitions of the last request's program may use
    /// of each other, as [`gcsl2_check::Declared::callees`] finds it: the
    /// sizes of its strongly connected components that are cycles, of
    /// definitions that may use each other, or one that may use itself,
    /// largest first; and how many definitions each may use, the
    /// dependencies of its computation besides what the program declares
    /// and its callees, in the order of the definitions. Only with the
    /// `count-computations` feature, to measure for later work.
    #[cfg(feature = "count-computations")]
    pub fn definition_graph(&self) -> (Vec<usize>, Vec<usize>) {
        let declared = self.front.ask(&checked::ProgramDeclared);
        let definitions = declared.definitions();
        let index: std::collections::HashMap<gcsl2_check::Definition, usize> = definitions
            .iter()
            .enumerate()
            .map(|(at, definition)| (*definition, at))
            .collect();
        let edges: Vec<Vec<usize>> = definitions
            .iter()
            .map(|definition| {
                declared
                    .callees(*definition)
                    .iter()
                    .filter_map(|callee| index.get(callee).copied())
                    .collect()
            })
            .collect();
        let used = edges.iter().map(Vec::len).collect();
        (cycles(&edges), used)
    }

    /// Every file found, as the engine has them now.
    fn snapshot(&mut self) -> SourceMap {
        // An analysis belongs to exactly one source map. A parse or
        // check also replaces that map, even at an unchanged revision.
        self.last_analysis = None;
        let mut sources = SourceMap::new();
        // A broad disk notification does not imply every file changed.
        // Keep stable file numbers, but release the trees of absent files.
        for file in files::add_files(&self.front, &mut sources) {
            self.front.evict(&files::Parsed(file));
        }
        sources
    }

    /// Adds every file found to `sources`, which held as many files as the
    /// session was made [`once`](Self::once) after.
    pub(crate) fn add_files(&self, sources: &mut SourceMap) {
        files::add_files(&self.front, sources);
    }

    pub(crate) fn paths(&self) -> std::collections::HashMap<FileId, PathBuf> {
        self.front.env().paths()
    }

    pub(crate) fn library_files(&self) -> Vec<FileId> {
        self.front.env().library_files()
    }

    /// Loads and checks the program that running the file at `path` would
    /// run, as [`run_file_with`](crate::run_file_with) and
    /// [`check_file`](crate::check_file) do, recording what checking
    /// learns for analysis.
    pub(crate) fn file_checked(
        &mut self,
        jobs: &dyn Jobs,
        path: &Path,
        request: FileRequest<'_>,
    ) -> io::Result<FileChecked> {
        let phases = Phases::start();
        let module_name = match request {
            FileRequest::Run(name) => name,
            FileRequest::Check | FileRequest::Analyze => None,
        };
        let loaded = load::load(
            &self.front,
            jobs,
            path,
            module_name,
            matches!(request, FileRequest::Analyze),
        )?;
        Ok(self.check_loaded(jobs, loaded, request, phases))
    }

    pub(crate) fn text_checked(
        &mut self,
        jobs: &dyn Jobs,
        name: &str,
        text: &str,
        module_name: Option<&str>,
    ) -> FileChecked {
        let phases = Phases::start();
        let loaded = load::load_text(&mut self.front, jobs, name, text, module_name);
        self.check_loaded(jobs, loaded, FileRequest::Run(module_name), phases)
    }

    fn check_loaded(
        &mut self,
        jobs: &dyn Jobs,
        loaded: load::Loaded,
        request: FileRequest<'_>,
        mut phases: Phases,
    ) -> FileChecked {
        let front = &mut self.front;
        let (prelude_file, prelude) = files::language_prelude(front);
        let mut diagnostics = loaded.diagnostics;
        for (_, unit) in loaded.modules.units() {
            for file in &unit.files {
                diagnostics.extend(file.parse.diagnostics().iter().cloned());
            }
        }
        phases.end(front.env(), "loading");
        let (declared, answers, _) = checked::declare_and_answer(
            front,
            jobs,
            checked::Loaded {
                baseline: None,
                modules: loaded.modules,
                prelude: (prelude_file, prelude),
                analyze: matches!(request, FileRequest::Analyze),
                link: matches!(request, FileRequest::Run(_)),
            },
            Some(loaded.entry),
            &mut phases,
        );
        let request = checked::RequestAnswers::new(front, &answers);
        let checked = declared.check_program(loaded.entry, loaded.file, Some(&request));
        #[cfg(feature = "path-check")]
        if crate::path_check::enabled() {
            crate::path_check::compare_run(
                front,
                &declared,
                &answers,
                loaded.entry,
                loaded.file,
                &checked,
            );
        }
        phases.end(front.env(), "statements");
        let mut order = loaded.order;
        order.push(prelude_file);
        diagnostics.extend(checked.diagnostics);
        crate::sort_diagnostics(&mut diagnostics, &order);
        FileChecked {
            path: loaded.path,
            order,
            diagnostics,
            program: checked.program,
            root_type: checked.root_type,
            #[cfg(test)]
            ty: checked.ty,
            host_declarations: checked.host_declarations,
            externs: checked.externs,
            operations: checked.operations,
            facts: checked.facts,
            _request: Some((declared, answers)),
        }
    }

    /// Checks a module as [`check_module`](crate::check_module) does, and
    /// gives what checking learned too if `analyze` is set.
    pub(crate) fn module_checked(
        &mut self,
        jobs: &dyn Jobs,
        path: &Path,
        analyze: bool,
    ) -> io::Result<(CheckedModule, Option<ProgramFacts>)> {
        let phases = Phases::start();
        let front = &mut self.front;
        let top = crate::module_top(front, path)?;
        let loaded = load::load_module(front, jobs, &top, analyze);
        Ok(self.check_module_loaded(jobs, top, loaded, analyze, phases))
    }

    fn check_module_loaded(
        &mut self,
        jobs: &dyn Jobs,
        top: PathBuf,
        loaded: load::LoadedModule,
        analyze: bool,
        mut phases: Phases,
    ) -> (CheckedModule, Option<ProgramFacts>) {
        let front = &mut self.front;
        let (prelude_file, prelude) = files::language_prelude(front);
        let mut diagnostics: Vec<Diagnostic> = loaded.diagnostics;
        for (_, unit) in loaded.modules.units() {
            for file in &unit.files {
                diagnostics.extend(file.parse.diagnostics().iter().cloned());
            }
        }
        let mut order = loaded.order;
        order.push(prelude_file);
        let any_file = loaded
            .units
            .iter()
            .any(|unit| !loaded.modules.unit(*unit).files.is_empty());
        let mut facts = None;
        phases.end(front.env(), "loading");
        if any_file {
            let (declared, mut answers, deferred) = checked::declare_and_answer(
                front,
                jobs,
                checked::Loaded {
                    baseline: if analyze {
                        self.baseline.as_ref().map(|saved| saved.snapshot.clone())
                    } else {
                        None
                    },
                    modules: loaded.modules,
                    prelude: (prelude_file, prelude),
                    analyze,
                    link: false,
                },
                None,
                &mut phases,
            );
            let (found, learned) = if analyze && self.overlay.recording {
                let result = checked::analyze_session(
                    front,
                    jobs,
                    &declared,
                    &loaded.units,
                    &mut answers,
                    deferred,
                );
                let had_diagnostics = !result.diagnostics.is_empty();
                if let Some(saved) = &self.baseline
                    && Arc::ptr_eq(&saved.snapshot, &result.baseline)
                {
                    // Once a broken baseline is repaired, the next edit
                    // can establish a clean one. A temporary error while
                    // editing a clean baseline leaves it usable.
                    if saved.had_diagnostics && !had_diagnostics {
                        self.baseline = None;
                    }
                } else {
                    self.baseline = Some(ModuleBaseline {
                        snapshot: result.baseline,
                        had_diagnostics,
                    });
                }
                #[cfg(any(test, feature = "count-computations"))]
                if result.reused_units != 0 {
                    *front
                        .env()
                        .computed
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .entry("ReusedUnitStatements")
                        .or_default() += result.reused_units;
                }
                (result.diagnostics, result.facts)
            } else {
                let request = checked::RequestAnswers::new(front, &answers);
                declared.analyze_units(&loaded.units, Some(&request))
            };
            #[cfg(feature = "path-check")]
            if crate::path_check::enabled() {
                crate::path_check::compare_module(&declared, &answers, &loaded.units, &found);
            }
            phases.end(front.env(), "statements");
            diagnostics.extend(found);
            facts = learned;
            drop((declared, answers));
            phases.end(front.env(), "dropping");
        }
        crate::sort_diagnostics(&mut diagnostics, &order);
        (CheckedModule { top, diagnostics }, facts)
    }
}

type CheckedRequest = (Arc<gcsl2_check::Declared>, gcsl2_check::ProgramAnswers);

/// A file's program, loaded and checked: what
/// [`Session::file_checked`] gives.
pub(crate) struct FileChecked {
    /// The file's path, normalized.
    pub(crate) path: PathBuf,
    /// Files in the order they were loaded.
    pub(crate) order: Vec<FileId>,
    /// The problems found, in the order they are shown.
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// The program, for a successful run request.
    pub(crate) program: Option<gcsl2_runtime::ir::Program>,
    pub(crate) root_type: gcsl2_runtime::types::RtType,
    #[cfg(test)]
    pub(crate) ty: gcsl2_check::Ty,
    pub(crate) host_declarations: Vec<gcsl2_check::HostDeclaration>,
    pub(crate) externs: Vec<gcsl2_check::ExternUse>,
    pub(crate) operations: Vec<gcsl2_diagnostics::Span>,
    /// What checking learned, if the request recorded it.
    pub(crate) facts: Option<ProgramFacts>,
    /// What the request declared and its answers, which a run lets go only
    /// once the program has run, with the session: letting them go before
    /// made a run of 3,000 directories 2.5% slower, though it does no more
    /// work, most likely because the program then ran in memory just freed
    /// rather than in new.
    pub(crate) _request: Option<CheckedRequest>,
}

/// The sizes of the strongly connected components of the graph whose
/// node `n` has an edge to each of `edges[n]` that are cycles: of more
/// than one node, or of one with an edge to itself; largest first.
/// Tarjan's algorithm, without recursion.
#[cfg(feature = "count-computations")]
fn cycles(edges: &[Vec<usize>]) -> Vec<usize> {
    const UNSEEN: usize = usize::MAX;
    let count = edges.len();
    let (mut order, mut low) = (vec![UNSEEN; count], vec![0; count]);
    let mut on_stack = vec![false; count];
    let (mut stack, mut sizes, mut next) = (Vec::new(), Vec::new(), 0);
    for start in 0..count {
        if order[start] != UNSEEN {
            continue;
        }
        // Each node being visited, with the place of its next edge.
        let mut visiting = vec![(start, 0)];
        order[start] = next;
        low[start] = next;
        next += 1;
        stack.push(start);
        on_stack[start] = true;
        while let Some(&mut (node, ref mut edge)) = visiting.last_mut() {
            if let Some(&to) = edges[node].get(*edge) {
                *edge += 1;
                if order[to] == UNSEEN {
                    order[to] = next;
                    low[to] = next;
                    next += 1;
                    stack.push(to);
                    on_stack[to] = true;
                    visiting.push((to, 0));
                } else if on_stack[to] {
                    low[node] = low[node].min(order[to]);
                }
                continue;
            }
            visiting.pop();
            if let Some(&(parent, _)) = visiting.last() {
                low[parent] = low[parent].min(low[node]);
            }
            if low[node] == order[node] {
                let mut size = 0;
                while let Some(member) = stack.pop() {
                    on_stack[member] = false;
                    size += 1;
                    if member == node {
                        break;
                    }
                }
                if size > 1 || edges[node].contains(&node) {
                    sizes.push(size);
                }
            }
        }
    }
    sizes.sort_unstable_by(|a, b| b.cmp(a));
    sizes
}

/// The paths of `paths` at `path` or below it.
fn under<'a>(paths: &'a BTreeSet<PathBuf>, path: &'a Path) -> impl Iterator<Item = &'a PathBuf> {
    // A path sorts before every path below it, and those below it sort
    // together, since paths are ordered by their components.
    paths
        .range::<Path, _>((Bound::Included(path), Bound::Unbounded))
        .take_while(move |found| found.starts_with(path))
}

/// The host a session reads through: its host's files, under the text of
/// each file a tool has given, recording each path read, so that a change
/// at a path invalidates what was read there. A session used once records
/// nothing, and has no text given.
struct Overlay {
    host: Arc<dyn Files>,
    /// Whether it records what is read.
    recording: bool,
    /// The text given for each file, by its path.
    texts: RwLock<BTreeMap<PathBuf, Arc<str>>>,
    read: Mutex<Read>,
}

/// The paths an [`Overlay`] has been asked to read.
#[derive(Default)]
struct Read {
    files: BTreeSet<PathBuf>,
    dirs: BTreeSet<PathBuf>,
}

impl Overlay {
    fn new(host: Arc<dyn Files>, recording: bool) -> Self {
        Self {
            host,
            recording,
            texts: RwLock::default(),
            read: Mutex::default(),
        }
    }

    fn texts(&self) -> std::sync::RwLockWriteGuard<'_, BTreeMap<PathBuf, Arc<str>>> {
        self.texts.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self) -> std::sync::MutexGuard<'_, Read> {
        self.read.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records that `path` was read, as a file, or a directory if `dir`.
    fn record(&self, path: &Path, dir: bool) {
        let mut read = self.read();
        let paths = if dir { &mut read.dirs } else { &mut read.files };
        if !paths.contains(path) {
            paths.insert(path.to_path_buf());
        }
    }
}

impl Files for Overlay {
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        if !self.recording {
            return self.host.read_dir(path);
        }
        self.record(path, true);
        let found = self.host.read_dir(path);
        let texts = self.texts.read().unwrap_or_else(PoisonError::into_inner);
        // What the texts given add: each file directly in it, and each
        // directory leading to one.
        let mut given = children(&texts, path).peekable();
        if given.peek().is_none() {
            return found;
        }
        // Only a missing directory can be supplied by open buffers.
        // Silencing other errors would invent an incomplete disk listing.
        let mut entries = match found {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(error) => return Err(error),
        };
        // Preserve the host's order and duplicates, then add each new
        // file or directory once in overlay order. Index both in one
        // pass so opening many siblings does not scan the listing per tab.
        let mut seen: HashSet<_> = entries
            .iter()
            .map(|entry| (Cow::Borrowed(entry.name.as_str()), entry.is_dir))
            .collect();
        let added: Vec<_> = given
            .filter(|entry| seen.insert(entry.clone()))
            .map(|(name, is_dir)| DirEntry {
                name: name.into_owned(),
                is_dir,
            })
            .collect();
        entries.extend(added);
        Ok(entries)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        if !self.recording {
            return self.host.read_file(path);
        }
        self.record(path, false);
        let texts = self.texts.read().unwrap_or_else(PoisonError::into_inner);
        match texts.get(path) {
            Some(text) => Ok(text.to_string()),
            None => self.host.read_file(path),
        }
    }

    fn find_module(&self, name: &str, importer: Option<&Path>) -> Option<PathBuf> {
        self.host.find_module(name, importer)
    }

    fn replace_standard(&self, name: &str) -> Option<PathBuf> {
        self.host.replace_standard(name)
    }

    fn display(&self, path: &Path) -> String {
        self.host.display(path)
    }
}

/// A session can be sent and shared between threads.
const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<Session>();
};

#[cfg(test)]
mod reuse;
#[cfg(test)]
mod tests;
