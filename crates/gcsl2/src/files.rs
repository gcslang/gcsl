//! Reading and parsing, as questions with remembered answers.
//!
//! A program's files are read and parsed through the engine: see
//! [`gcsl2_engine`]. Each is a question asked when something first needs
//! its answer, which is then remembered and shared between threads:
//!
//! - [`Text`]: a file's text, as the host reads it, or as an extension's
//!   prelude is given, or the language's prelude. It is an input, so it
//!   can be replaced, as an editor's unsaved text is, or read again.
//! - [`Entries`]: what a directory holds, as the host lists it. An input
//!   too.
//! - [`Listing`]: a directory's files, by what each is to the language:
//!   its marker files and its member files.
//! - [`Parsed`]: a file's syntax tree. Each file parses alone, so files
//!   can be parsed on several threads at once.
//!
//! The prelude's files are files too, the language's, [`Source::Language`],
//! and the library's, [`Source::PreludeFile`], so an engine builds each
//! one's tree once however many requests it serves: [`language_prelude`].
//! It is not parsed: its tree was prepared when `gcsl2` was built (see
//! [`gcsl2_check::PreludeFile`]). Declaring
//! them is still each request's: see plan step 6 in
//! `docs/design/checker-on-the-engine.md`, and `docs/design/prelude-and-statements.md`.
//!
//! [`module_files`] lists every file of a module, a level of directories
//! at a time, each level as a set of jobs, for parsing a whole module.
//!
//! A file's [`FileId`] is given by the request that first finds it, in
//! the order it finds files, before the file is parsed: a parse's
//! diagnostics point into its file. So parsing many files at once on the
//! host's threads gives the same identifiers, and the same diagnostics,
//! as parsing them one at a time. A file keeps its identifier for as long
//! as the engine lives, so in a [`Session`](crate::Session) the
//! identifiers are in the order the session's requests first found the
//! files, not the order the latest request found them in. Diagnostics are
//! shown in the latest request's order whatever the identifiers.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use gcsl2_diagnostics::{FileId, SourceMap};
use gcsl2_engine::{CutShort, Cx, Cycle, Engine, Input, Jobs, Question};
use gcsl2_syntax::Parse;

use crate::host::{DirEntry, FileKind, Files, Options};

/// Where a file's text comes from.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Source {
    /// A file the host has, at this path.
    Path(PathBuf),
    /// The prelude of the extension at this place in the options.
    Prelude(usize),
    /// The language's prelude, [`gcsl2_check::PRELUDE`], which every file
    /// sees: its tree built once for each engine, however many requests it
    /// serves.
    Language,
    /// A file of the prelude's module written in the library, by name, as
    /// `print.gcsl`: see [`gcsl2_check::PRELUDE_LIBRARY`].
    PreludeFile(&'static str),
    Standard(&'static str),
}

/// What the front end's questions are asked in: the host, the options,
/// and the files found so far.
pub(crate) struct Env {
    pub(crate) host: Arc<dyn Files>,
    pub(crate) options: Options,
    pub(crate) mode: crate::program::RunMode,
    files: Mutex<FoundFiles>,
    // An optional optimization only. Text remains the tracked dependency.
    pub(crate) buffers: Mutex<HashMap<PathBuf, gcsl2_syntax::SharedParse>>,
    /// How many computations of each kind of question have begun, by the
    /// question's type's name: see [`computing`].
    #[cfg(any(test, feature = "count-computations"))]
    pub(crate) computed: Mutex<std::collections::BTreeMap<&'static str, usize>>,
    /// How long each phase of the requests since they were last asked for
    /// took, in order: see [`Phases`].
    #[cfg(feature = "count-computations")]
    pub(crate) phases: Mutex<Vec<(&'static str, std::time::Duration)>>,
    /// How often definitions have been checked alone, to test that each is
    /// checked once however many threads need it.
    #[cfg(test)]
    pub(crate) counts: Counts,
}

/// How often definitions have been checked alone: see [`Env::counts`].
#[cfg(test)]
#[derive(Default)]
pub(crate) struct Counts {
    /// Computations begun, including those cut short.
    pub(crate) started: std::sync::atomic::AtomicUsize,
    /// Computations that gave an answer, which is remembered: one for each
    /// definition, however many threads need it.
    pub(crate) finished: std::sync::atomic::AtomicUsize,
    /// Computations cut short while checking, not before: by a definition
    /// their callees did not list.
    pub(crate) cut_checking: std::sync::atomic::AtomicUsize,
}

/// The files found, each with its identifier.
struct FoundFiles {
    /// The identifier of the first, which follows those of the source map
    /// the files are added to.
    first: u32,
    /// Each file's source and the name it is shown by, by its identifier.
    found: Vec<(Source, String)>,
    /// Each file's identifier, by its source.
    ids: HashMap<Source, FileId>,
    library: Vec<FileId>,
}

/// The engine the front end's questions are asked of.
pub(crate) type Front = Engine<Env>;

impl Env {
    /// An environment for `host` and `options`, whose files are to be
    /// added to `sources`, after those it holds.
    pub(crate) fn new(host: Arc<dyn Files>, options: Options, sources: &SourceMap) -> Self {
        Self {
            host,
            buffers: Mutex::default(),
            options,
            mode: crate::program::RunMode::Host,
            files: Mutex::new(FoundFiles {
                first: u32::try_from(sources.len()).expect("fewer than 2 ** 32 files"),
                found: Vec::new(),
                ids: HashMap::new(),
                library: Vec::new(),
            }),
            #[cfg(any(test, feature = "count-computations"))]
            computed: Mutex::default(),
            #[cfg(feature = "count-computations")]
            phases: Mutex::default(),
            #[cfg(test)]
            counts: Counts::default(),
        }
    }

    fn files(&self) -> std::sync::MutexGuard<'_, FoundFiles> {
        self.files.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The identifier of the file `source`, given the next one if it has
    /// none yet.
    pub(crate) fn file(&self, source: &Source) -> FileId {
        self.file_named(source, None)
    }

    pub(crate) fn file_named(&self, source: &Source, name: Option<&str>) -> FileId {
        let mut files = self.files();
        if let Some(id) = files.ids.get(source) {
            return *id;
        }
        let index = u32::try_from(files.found.len()).expect("fewer than 2 ** 32 files");
        let id = FileId::from_index(files.first + index);
        let name = name.map_or_else(
            || match source {
                Source::Path(path) => self.host.display(path),
                Source::Prelude(index) => {
                    format!("<prelude of .{}>", self.options.extensions[*index].name)
                }
                Source::Language => "<prelude>".to_owned(),
                Source::PreludeFile(name) => format!("<prelude/{name}>"),
                Source::Standard(name) => format!("<standard module {name}>"),
            },
            str::to_owned,
        );
        files.found.push((source.clone(), name));
        files.ids.insert(source.clone(), id);
        if matches!(
            source,
            Source::Language | Source::PreludeFile(_) | Source::Standard(_)
        ) {
            files.library.push(id);
        }
        id
    }

    pub(crate) fn library_files(&self) -> Vec<FileId> {
        self.files().library.clone()
    }

    pub(crate) fn file_count(&self) -> usize {
        self.files().found.len()
    }

    /// The files backed by paths, by source identifier.
    pub(crate) fn paths(&self) -> HashMap<FileId, PathBuf> {
        self.files()
            .ids
            .iter()
            .filter_map(|(source, &id)| match source {
                Source::Path(path) => Some((id, path.clone())),
                _ => None,
            })
            .collect()
    }

    /// The identifier of the file `source`, which a request has given it
    /// already: for a question, which must not give one, since the order
    /// identifiers are given in is the request's.
    ///
    /// # Panics
    ///
    /// If no request has found the file.
    pub(crate) fn found_file(&self, source: &Source) -> FileId {
        *self
            .files()
            .ids
            .get(source)
            .expect("a request finds a file before a question asks for it")
    }

    /// The identifier of the file `source`, if a request has given it one.
    pub(crate) fn known_file(&self, source: &Source) -> Option<FileId> {
        self.files().ids.get(source).copied()
    }

    /// Where the text of file `id` comes from.
    fn source(&self, id: FileId) -> Source {
        let files = self.files();
        let index = (id.index() - files.first) as usize;
        files.found[index].0.clone()
    }
}

/// Counts a computation of a question of type `Q` begun, one cut short
/// included, with the `count-computations` feature, and in the crate's
/// tests, to measure what a session computes again after an edit.
/// Otherwise it does nothing.
#[inline]
pub(crate) fn computing<Q>(cx: &Cx<'_, Env>) {
    #[cfg(any(test, feature = "count-computations"))]
    {
        let name = std::any::type_name::<Q>();
        let name = name.rsplit("::").next().unwrap_or(name);
        *cx.env()
            .computed
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(name)
            .or_default() += 1;
    }
    #[cfg(not(any(test, feature = "count-computations")))]
    let _ = (cx, std::marker::PhantomData::<Q>);
}

/// The time each phase of a request takes, with the `count-computations`
/// feature, recorded in the order they end: see
/// `Session::phases`. Otherwise it does
/// nothing, and costs nothing.
pub(crate) struct Phases {
    #[cfg(feature = "count-computations")]
    since: std::time::Instant,
}

impl Phases {
    /// Phases starting now.
    #[inline]
    pub(crate) fn start() -> Self {
        Self {
            #[cfg(feature = "count-computations")]
            since: std::time::Instant::now(),
        }
    }

    /// Records that the phase `name` of a request of `env` has ended, and
    /// the next begins.
    #[inline]
    pub(crate) fn end(&mut self, env: &Env, name: &'static str) {
        #[cfg(feature = "count-computations")]
        {
            let now = std::time::Instant::now();
            env.phases
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((name, now - self.since));
            self.since = now;
        }
        #[cfg(not(feature = "count-computations"))]
        let _ = (env, name);
    }
}

/// Adds every file `front` has found to `sources`, in the order of their
/// identifiers, which follow those `sources` held when it was made.
pub(crate) fn add_files(front: &Front, sources: &mut SourceMap) -> Vec<FileId> {
    let found = front.env().files().found.clone();
    let mut absent = Vec::new();
    for (source, name) in found {
        match front.ask(&Text(source)) {
            Ok(text) => {
                sources.add(name, text);
            }
            Err(_) => absent.push(sources.add(name, "")),
        }
    }
    absent
}

/// The language's prelude, parsed, and its file: asked for once a request
/// has found its own files, so that its identifier follows theirs.
pub(crate) fn language_prelude(front: &Front) -> (FileId, Arc<Parse>) {
    let file = front.env().file(&Source::Language);
    (file, front.ask(&Parsed(file)))
}

/// The text of a file: an input.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Text(pub(crate) Source);

/// A file's text, or why it cannot be read.
pub(crate) type TextAnswer = Result<Arc<str>, Arc<io::Error>>;

impl Question<Env> for Text {
    type Answer = TextAnswer;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<TextAnswer, CutShort> {
        computing::<Self>(cx);
        Ok(match &self.0 {
            Source::Path(path) => cx
                .env()
                .host
                .read_file(path)
                .map(Arc::from)
                .map_err(Arc::new),
            Source::Prelude(index) => Ok(cx.env().options.extensions[*index]
                .prelude
                .as_deref()
                .unwrap_or_default()
                .into()),
            Source::Language | Source::PreludeFile(_) => Ok(prelude_file(&self.0)
                .expect("a file of the prelude's module")
                .text
                .into()),
            Source::Standard(name) => Ok(crate::standard::module(name).unwrap().1.into()),
        })
    }

    fn recover(&self, _: &Cycle) -> TextAnswer {
        unreachable!("reading a file asks for nothing")
    }

    fn same(old: &TextAnswer, new: &TextAnswer) -> bool {
        matches!((old, new), (Ok(old), Ok(new)) if old == new)
    }
}

impl Input<Env> for Text {}

/// The file of the prelude's module that `source` is, if it is one: the
/// language's or one of the library's, each with its tree, prepared when
/// `gcsl2` was built.
fn prelude_file(source: &Source) -> Option<&'static gcsl2_check::PreludeFile> {
    match source {
        Source::Language => Some(&gcsl2_check::PRELUDE_FILE),
        Source::PreludeFile(name) => gcsl2_check::PRELUDE_LIBRARY
            .iter()
            .find(|file| file.name == *name),
        _ => None,
    }
}

/// The error reading a file gave, to give again.
pub(crate) fn io_error(error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), error.to_string())
}

/// What a directory holds: an input. `None` if it cannot be read.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Entries(pub(crate) PathBuf);

impl Question<Env> for Entries {
    type Answer = Option<Arc<[DirEntry]>>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        Ok(cx.env().host.read_dir(&self.0).ok().map(Arc::from))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("reading a directory asks for nothing")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

impl Input<Env> for Entries {}

/// A directory's files, by what each is to the language.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Listing(pub(crate) PathBuf);

/// What [`Listing`] gives.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub(crate) struct DirListing {
    /// Whether it can be read.
    pub(crate) readable: bool,
    /// Its marker files, by name, in order.
    pub(crate) markers: Vec<String>,
    /// The files that are members of it, with what each is: a marker file
    /// first, then the rest by name.
    pub(crate) members: Vec<(String, FileKind)>,
}

impl Question<Env> for Listing {
    type Answer = Arc<DirListing>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let Some(entries) = cx.ask(&Entries(self.0.clone()))? else {
            return Ok(Arc::default());
        };
        let options = &cx.env().options;
        let mut markers: Vec<String> = entries
            .iter()
            .filter(|entry| !entry.is_dir && options.is_marker(&entry.name))
            .map(|entry| entry.name.clone())
            .collect();
        markers.sort();
        let mut members: Vec<(String, FileKind)> = entries
            .iter()
            .filter(|entry| !entry.is_dir)
            .filter_map(|entry| {
                let kind = options.kind_of(&entry.name)?;
                kind.member.then(|| (entry.name.clone(), kind))
            })
            .collect();
        members.sort_by(|(a, _), (b, _)| (!markers.contains(a), a).cmp(&(!markers.contains(b), b)));
        Ok(Arc::new(DirListing {
            readable: true,
            markers,
            members,
        }))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("listing a directory asks only for its entries")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

/// A file's syntax tree, by the file's identifier.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Parsed(pub(crate) FileId);

impl Question<Env> for Parsed {
    type Answer = Arc<Parse>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Arc<Parse>, CutShort> {
        computing::<Self>(cx);
        let source = cx.env().source(self.0);
        let text = cx
            .ask(&Text(source.clone()))?
            .unwrap_or_else(|_| Arc::from(""));
        // A file of the prelude whose text is the one it was built with is
        // its tree as prepared from that text. Comparing costs about a
        // microsecond; no one sets a prelude's text today, but if one were
        // set, it would be parsed as any file's.
        if let Some(prelude) = prelude_file(&source)
            && *text == *prelude.text
        {
            return Ok(Arc::new(prelude.parse(self.0)));
        }
        if let Source::Path(path) = &source {
            let buffer = cx
                .env()
                .buffers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(path)
                .cloned();
            if let Some(buffer) = buffer
                && buffer.text() == &text
            {
                return Ok(Arc::new(buffer.in_file(self.0)));
            }
        }
        Ok(Arc::new(gcsl2_syntax::parse(self.0, &text)))
    }

    fn recover(&self, _: &Cycle) -> Arc<Parse> {
        unreachable!("parsing a file asks only for its text")
    }
}

/// The path of every file of the module whose top is the directory at
/// `top`: the member files of it and of each directory below it, but not
/// of a module nested inside it. Directories are listed as jobs, a level
/// at a time; the files are in the order of their directories, a level at
/// a time, and in each directory as [`DirListing::members`] has them.
pub(crate) fn module_files(front: &Front, jobs: &dyn Jobs, top: &Path) -> Vec<PathBuf> {
    module_dirs(front, jobs, top)
        .into_iter()
        .flat_map(|dir| {
            let listing = front.ask(&Listing(dir.clone()));
            listing
                .members
                .iter()
                .map(|(name, _)| dir.join(name))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// The path of every directory of the module whose top is the directory at
/// `top`, but not of a module nested inside it: the top, then each level
/// of directories below it in turn, each level by name. Directories are
/// listed as jobs, a level at a time.
pub(crate) fn module_dirs(front: &Front, jobs: &dyn Jobs, top: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut level = vec![top.to_path_buf()];
    while !level.is_empty() {
        let listings: Vec<Listing> = level.iter().cloned().map(Listing).collect();
        let listings = front.ask_all(jobs, &listings);
        let mut next = Vec::new();
        for (dir, listing) in level.iter().zip(listings) {
            // A directory with its own marker is a module of its own.
            if dir != top && !listing.markers.is_empty() {
                continue;
            }
            dirs.push(dir.clone());
            let entries = front.ask(&Entries(dir.clone()));
            let mut dirs: Vec<&str> = entries
                .iter()
                .flat_map(|entries| entries.iter())
                .filter(|entry| entry.is_dir)
                .map(|entry| entry.name.as_str())
                .collect();
            dirs.sort_unstable();
            next.extend(dirs.into_iter().map(|name| dir.join(name)));
        }
        level = next;
    }
    dirs
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::MemoryHost;

    /// The language's prelude is parsed once for each engine, however
    /// many requests ask for it.
    #[test]
    fn the_prelude_is_parsed_once_for_each_engine() {
        let sources = SourceMap::new();
        let front = Front::new(Env::new(
            Arc::new(MemoryHost::new()),
            Options::new(),
            &sources,
        ));
        let (first_file, first) = language_prelude(&front);
        let (second_file, second) = language_prelude(&front);
        assert_eq!(first_file, second_file);
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.diagnostics().is_empty());
    }
}
