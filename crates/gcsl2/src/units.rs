//! Units and where imports lead, as questions with remembered answers.
//!
//! A unit is a directory of a module, whose files share one scope, or a
//! file that stands alone: see [`gcsl2_check::Unit`]. What each is, and
//! where each import's path leads, depends only on the directories and
//! files the host has, so each is a question, whose answer is remembered,
//! shared, and found again only when a directory or file it read changes:
//!
//! - [`DirUnit`]: a directory's unit: its name, the directory above it in
//!   its module, its module's top, and its member files.
//! - [`ImportTarget`]: the unit an import's path leads to, from where the
//!   import is written, or why it leads to none.
//! - [`FindModule`]: where the host finds the module of a name: an input.
//!
//! A unit is named by a [`UnitKey`], which is where it is, so that its
//! identity does not depend on the order in which units are found, or on
//! the thread that finds them. The loader, [`load`](crate::load), gives
//! the checker each unit it reaches a [`gcsl2_check::UnitId`] in the order
//! it reaches them, as before.
//!
//! The rules for paths are in [`load`](crate::load).

use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gcsl2_diagnostics::{FileId, TextRange};
use gcsl2_engine::{CutShort, Cx, Cycle, Input, Question};
use gcsl2_syntax::ast::{ImportPath, StringPart};

use crate::files::{Entries, Env, Front, Listing, Source, Text, computing};
use crate::host::{FileKind, normalize};

/// What questions are asked through: the engine, from a request, or a
/// computation's [`Cx`], which records what it asks.
pub(crate) trait Ask {
    /// Why an ask gives no answer: never, for a request, which tries
    /// again; [`CutShort`], for a computation, which gives up.
    type Stop;

    /// The answer to `question`.
    fn ask<Q: Question<Env>>(&self, question: &Q) -> Result<Q::Answer, Self::Stop>;
}

impl Ask for Front {
    type Stop = Infallible;

    fn ask<Q: Question<Env>>(&self, question: &Q) -> Result<Q::Answer, Infallible> {
        Ok(Front::ask(self, question))
    }
}

impl Ask for Cx<'_, Env> {
    type Stop = CutShort;

    fn ask<Q: Question<Env>>(&self, question: &Q) -> Result<Q::Answer, CutShort> {
        Cx::ask(self, question)
    }
}

/// Where a unit is, which identifies it. Ordered, so that a group of
/// units can be named by its least.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) enum UnitKey {
    /// A directory of a module, at this path.
    Dir(PathBuf),
    /// A file that stands alone, at this path.
    Alone(PathBuf),
    /// The prelude of the extension at this place in the options.
    Prelude(usize),
    /// The language's prelude, a module of its own: see
    /// [`gcsl2_check::Modules::set_prelude`].
    Language,
    /// A module shipped with the language.
    Standard(&'static str),
}

impl UnitKey {
    /// Whether it is a directory of a module, whose object holds every
    /// public declaration of its files.
    pub(crate) fn is_dir(&self) -> bool {
        matches!(self, Self::Dir(_) | Self::Standard(_))
    }
}

/// The files of a unit, as the loader finds them.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct UnitFiles(pub(crate) UnitKey);

/// What [`UnitFiles`] gives.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct FilesInfo {
    /// The top of the module its unquoted paths start at, if it is in one.
    pub(crate) top: Option<PathBuf>,
    /// Its files that can be read, in its order, each with its path: none
    /// for a prelude's.
    pub(crate) files: Vec<(FileId, PathBuf)>,
}

impl FilesInfo {
    /// Its files' identifiers, in order, as [`Declared`] is keyed.
    ///
    /// [`Declared`]: crate::declared::Declared
    pub(crate) fn ids(&self) -> Arc<[FileId]> {
        self.files.iter().map(|(file, _)| *file).collect()
    }
}

impl Question<Env> for UnitFiles {
    type Answer = Arc<FilesInfo>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let readable = |path: &Path| -> Result<Option<(FileId, PathBuf)>, CutShort> {
            let source = Source::Path(path.to_path_buf());
            Ok(cx
                .ask(&Text(source.clone()))?
                .is_ok()
                .then(|| (cx.env().found_file(&source), path.to_path_buf())))
        };
        let (top, files) = match &self.0 {
            UnitKey::Dir(path) => {
                let dir = cx.ask(&DirUnit(path.clone()))?;
                let mut files = Vec::new();
                for (path, _) in &dir.members {
                    files.extend(readable(path)?);
                }
                (dir.top.clone(), files)
            }
            UnitKey::Alone(path) => {
                let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                (find_top(cx, &dir)?, readable(path)?.into_iter().collect())
            }
            UnitKey::Prelude(index) => {
                let file = cx.env().found_file(&Source::Prelude(*index));
                (None, vec![(file, PathBuf::new())])
            }
            UnitKey::Language => {
                // The language's file, and those of the library the program
                // loaded.
                let mut files = vec![(cx.env().found_file(&Source::Language), PathBuf::new())];
                for prelude in gcsl2_check::PRELUDE_LIBRARY {
                    if let Some(file) = cx.env().known_file(&Source::PreludeFile(prelude.name)) {
                        files.push((file, PathBuf::new()));
                    }
                }
                (None, files)
            }
            UnitKey::Standard(name) => {
                let file = cx.env().found_file(&Source::Standard(name));
                (None, vec![(file, PathBuf::new())])
            }
        };
        Ok(Arc::new(FilesInfo { top, files }))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("a unit's files ask only about directories above it")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

/// The last segment of `path`, as text.
pub(crate) fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Only a named directory has a parent given by removing a component.
/// In a normalized relative path such as `../..`, removing a leading
/// `..` would take us back towards the current directory.
fn parent_directory(dir: &Path) -> Option<&Path> {
    dir.file_name()?;
    dir.parent()
}

/// The top of the module the directory at `dir` is in: the nearest
/// directory, at or above it, with a marker file.
pub(crate) fn find_top<A: Ask>(ask: &A, dir: &Path) -> Result<Option<PathBuf>, A::Stop> {
    let mut at = Some(dir.to_path_buf());
    while let Some(dir) = at {
        if !ask.ask(&Listing(dir.clone()))?.markers.is_empty() {
            return Ok(Some(dir));
        }
        at = parent_directory(&dir).map(Path::to_path_buf);
    }
    Ok(None)
}

/// The unit of the directory at this path, which is a directory of a
/// module.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct DirUnit(pub(crate) PathBuf);

/// What [`DirUnit`] gives.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct DirInfo {
    /// Its name: its path from its module's top, or, for the top, where it
    /// is, as the host shows it.
    pub(crate) name: String,
    /// The directory above it in its module, unless it is the module's
    /// top.
    pub(crate) parent: Option<PathBuf>,
    /// Its module's top, which its unquoted paths start at.
    pub(crate) top: Option<PathBuf>,
    /// Its marker files, in order.
    pub(crate) markers: Vec<String>,
    /// Its member files, with what each is: the marker first, then the
    /// rest by name.
    pub(crate) members: Vec<(PathBuf, FileKind)>,
}

impl Question<Env> for DirUnit {
    type Answer = Arc<DirInfo>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        let path = &self.0;
        let listing = cx.ask(&Listing(path.clone()))?;
        let markers = listing.markers.clone();
        let parent = match parent_directory(path) {
            Some(parent) if markers.is_empty() => Some((
                parent.to_path_buf(),
                cx.ask(&DirUnit(parent.to_path_buf()))?,
            )),
            _ => None,
        };
        let name = match &parent {
            Some((_, above)) if above.parent.is_some() => {
                format!("{}/{}", above.name, file_name(path))
            }
            Some(_) => file_name(path),
            None => cx.env().host.display(path),
        };
        let top = if markers.is_empty() {
            parent.as_ref().and_then(|(_, above)| above.top.clone())
        } else {
            Some(path.clone())
        };
        let members = listing
            .members
            .iter()
            .map(|(name, kind)| (path.join(name), *kind))
            .collect();
        Ok(Arc::new(DirInfo {
            name,
            parent: parent.map(|(path, _)| path),
            top,
            markers,
            members,
        }))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("a directory's unit asks only for those above it")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

/// Where the host finds the module named `name`, imported from the module
/// whose top is `importer`: an input.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct FindModule {
    pub(crate) name: String,
    pub(crate) importer: Option<PathBuf>,
}

/// The host's explicit replacement for a standard module, if any.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ReplaceStandard(pub(crate) &'static str);

impl Question<Env> for ReplaceStandard {
    type Answer = Option<PathBuf>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        Ok(cx
            .env()
            .host
            .replace_standard(self.0)
            .map(|top| normalize(&top)))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("finding a replacement asks for nothing")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

impl Input<Env> for ReplaceStandard {}

impl Question<Env> for FindModule {
    type Answer = Option<PathBuf>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        Ok(cx
            .env()
            .host
            .find_module(&self.name, self.importer.as_deref())
            .map(|top| normalize(&top)))
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("finding a module asks for nothing")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

impl Input<Env> for FindModule {}

/// An import's path, as written.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) enum ImportSpec {
    /// Unquoted: from the top of the importing file's module.
    Unquoted(String),
    /// Quoted, with no interpolation: relative to the importing file, if
    /// it starts with `./` or `../`, otherwise another module.
    Quoted(String),
}

impl ImportSpec {
    /// The path `path` as written: `None` if it is neither quoted nor
    /// unquoted, which the parser has reported; an error, with where, if it
    /// interpolates, which a path cannot.
    pub(crate) fn of(path: &ImportPath) -> Result<Option<Self>, TextRange> {
        if let Some(text) = path.unquoted() {
            return Ok(Some(Self::Unquoted(text)));
        }
        let Some(string) = path.string() else {
            return Ok(None);
        };
        let mut text = String::new();
        for part in string.parts() {
            match part {
                StringPart::Text(token) => text.push_str(token.text()),
                StringPart::Interpolation(interpolation) => {
                    return Err(interpolation.syntax().text_range());
                }
            }
        }
        Ok(Some(Self::Quoted(text)))
    }

    /// The path as written.
    pub(crate) fn text(&self) -> &str {
        match self {
            Self::Unquoted(text) | Self::Quoted(text) => text,
        }
    }
}

impl ImportTarget {
    /// The question of where `spec`, written in the file at `file`, in a
    /// unit whose unquoted paths start at `top`, leads: what the loader
    /// asks, and what anything else that needs to know asks, so that the
    /// two ask the same question and cannot disagree.
    pub(crate) fn new(top: Option<PathBuf>, file: &Path, spec: ImportSpec) -> Self {
        // Only a relative path depends on where the file is.
        let dir = match &spec {
            ImportSpec::Quoted(text) if is_relative(text) => {
                file.parent().unwrap_or(Path::new("")).to_path_buf()
            }
            _ => PathBuf::new(),
        };
        Self { top, dir, spec }
    }
}

/// Whether the quoted path `text` is relative to the importing file.
pub(crate) fn is_relative(text: &str) -> bool {
    text == "." || text == ".." || text.starts_with("./") || text.starts_with("../")
}

/// The unit an import's path leads to, from where the import is written.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(crate) struct ImportTarget {
    /// The top of the importing file's module, if it is in one.
    pub(crate) top: Option<PathBuf>,
    /// The importing file's directory.
    pub(crate) dir: PathBuf,
    pub(crate) spec: ImportSpec,
}

/// Why an import's path leads to no unit.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum ImportError {
    /// An unquoted path in a file in no module.
    NoModule,
    /// An unquoted path with `*`.
    Many,
    /// No such directory in the module: the path up to the segment that
    /// leads nowhere, and the module's top, as the host shows it.
    NoDir { missing: String, top: String },
    /// No such directory, in a path written with dots, as old GCSL wrote
    /// them, which would lead to one written with `/`.
    Dotted { fixed: String },
    /// A relative path to nothing.
    NoFileOrDir,
    /// A relative path to a directory in no module.
    NotInModule,
    /// A module found without a marker file, where the host shows it.
    NoMarker { name: String, found: String },
    /// A module without the directory named in it.
    ModuleNoDir { name: String, missing: String },
    /// No module of the name.
    NoSuchModule,
    /// An ordinary host module mapped to a standard name.
    StandardCollision { name: &'static str, found: String },
}

impl Question<Env> for ImportTarget {
    type Answer = Result<ResolvedImport, ImportError>;

    fn compute(&self, cx: &Cx<'_, Env>) -> Result<Self::Answer, CutShort> {
        computing::<Self>(cx);
        match &self.spec {
            ImportSpec::Unquoted(text) => self.unquoted(cx, text).map(unnamed),
            ImportSpec::Quoted(text) if is_relative(text) => {
                relative(cx, &normalize(&self.dir.join(text))).map(unnamed)
            }
            ImportSpec::Quoted(text) => self.module(cx, text),
        }
    }

    fn recover(&self, _: &Cycle) -> Self::Answer {
        unreachable!("where an import leads asks only about directories")
    }

    fn same(old: &Self::Answer, new: &Self::Answer) -> bool {
        old == new
    }
}

/// Where an import leads, or [`CutShort`].
type Target = Result<UnitKey, ImportError>;

/// The unit an import reaches and, for a named import, the module that
/// supplied it. A path inside that module uses the module's prefix.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct ResolvedImport {
    pub(crate) key: UnitKey,
    pub(crate) module: Option<(PathBuf, String)>,
    pub(crate) replacement: Option<&'static str>,
}

fn unnamed(target: Target) -> Result<ResolvedImport, ImportError> {
    target.map(|key| ResolvedImport {
        key,
        module: None,
        replacement: None,
    })
}

impl ImportTarget {
    /// Where an unquoted path leads, from the top of the module.
    fn unquoted(&self, cx: &Cx<'_, Env>, text: &str) -> Result<Target, CutShort> {
        let Some(top) = &self.top else {
            return Ok(Err(ImportError::NoModule));
        };
        if text.contains('*') {
            return Ok(Err(ImportError::Many));
        }
        Ok(match walk(cx, top, text.split('/'))? {
            Ok(dir) => Ok(UnitKey::Dir(dir)),
            Err(reached) => {
                // Old GCSL wrote paths with dots.
                if !text.contains('/')
                    && text.contains('.')
                    && walk(cx, top, text.split('.'))?.is_ok()
                {
                    return Ok(Err(ImportError::Dotted {
                        fixed: text.replace('.', "/"),
                    }));
                }
                let missing: Vec<&str> = text.split('/').take(reached + 1).collect();
                Err(ImportError::NoDir {
                    missing: missing.join("/"),
                    top: cx.env().host.display(top),
                })
            }
        })
    }

    /// Where a quoted path naming another module leads.
    fn module(
        &self,
        cx: &Cx<'_, Env>,
        text: &str,
    ) -> Result<Result<ResolvedImport, ImportError>, CutShort> {
        let segments: Vec<&str> = text.split('/').collect();
        if let Some((name, _)) = crate::standard::module(segments[0]) {
            let replacement = cx.ask(&ReplaceStandard(name))?;
            if let Some(top) = replacement {
                return self.named(cx, name.to_owned(), top, &segments[1..], Some(name));
            }
            if let Some(top) = cx.ask(&FindModule {
                name: name.to_owned(),
                importer: self.top.clone(),
            })? {
                return Ok(Err(ImportError::StandardCollision {
                    name,
                    found: cx.env().host.display(&top),
                }));
            }
            return Ok(if segments.len() == 1 {
                unnamed(Ok(UnitKey::Standard(name)))
            } else {
                Err(ImportError::ModuleNoDir {
                    name: name.to_owned(),
                    missing: segments[1].to_owned(),
                })
            });
        }
        // A host that finds a module as a directory of its name finds a
        // directory inside one as well, which holds no marker file. The
        // module is then a shorter start of the path, and the report, if
        // none holds one, is of the longest.
        let mut unmarked = None;
        for length in (1..=segments.len()).rev() {
            let name = segments[..length].join("/");
            let Some(top) = cx.ask(&FindModule {
                name: name.clone(),
                importer: self.top.clone(),
            })?
            else {
                continue;
            };
            match self.named(cx, name, top, &segments[length..], None)? {
                Err(error @ ImportError::NoMarker { .. }) => {
                    unmarked.get_or_insert(error);
                }
                resolved => return Ok(resolved),
            }
        }
        Ok(Err(unmarked.unwrap_or(ImportError::NoSuchModule)))
    }

    fn named(
        &self,
        cx: &Cx<'_, Env>,
        name: String,
        top: PathBuf,
        segments: &[&str],
        replacement: Option<&'static str>,
    ) -> Result<Result<ResolvedImport, ImportError>, CutShort> {
        if cx.ask(&Listing(top.clone()))?.markers.is_empty() {
            return Ok(Err(ImportError::NoMarker {
                name,
                found: cx.env().host.display(&top),
            }));
        }
        Ok(match walk(cx, &top, segments.iter().copied())? {
            Ok(dir) => Ok(ResolvedImport {
                key: UnitKey::Dir(dir),
                module: Some((top, name)),
                replacement,
            }),
            Err(reached) => Err(ImportError::ModuleNoDir {
                name,
                missing: segments[..=reached].join("/"),
            }),
        })
    }
}

/// Where a quoted path relative to the importing file leads, to `path`: a
/// directory of a module, or a file, which stands alone.
fn relative(cx: &Cx<'_, Env>, path: &Path) -> Result<Target, CutShort> {
    if cx.ask(&Text(Source::Path(path.to_path_buf())))?.is_ok() {
        return Ok(Ok(UnitKey::Alone(path.to_path_buf())));
    }
    if cx.ask(&Entries(path.to_path_buf()))?.is_none() {
        return Ok(Err(ImportError::NoFileOrDir));
    }
    if find_top(cx, path)?.is_none() {
        return Ok(Err(ImportError::NotInModule));
    }
    Ok(Ok(UnitKey::Dir(path.to_path_buf())))
}

/// The directory that `segments` lead to from the directory at `from`,
/// each segment exactly a directory's name; the number of the first
/// segment that leads nowhere, if one does.
fn walk<'s>(
    cx: &Cx<'_, Env>,
    from: &Path,
    segments: impl Iterator<Item = &'s str>,
) -> Result<Result<PathBuf, usize>, CutShort> {
    let mut dir = from.to_path_buf();
    for (index, segment) in segments.enumerate() {
        let segment = segment.trim_matches('`');
        let found = !segment.is_empty()
            && segment != "."
            && segment != ".."
            && cx.ask(&Entries(dir.clone()))?.is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| entry.is_dir && entry.name == segment)
            });
        if !found {
            return Ok(Err(index));
        }
        dir.push(segment);
    }
    Ok(Ok(dir))
}
