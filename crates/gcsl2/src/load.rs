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
//! - **Any other quoted path** names another module, which the host finds,
//!   and can go on to name a directory inside it:
//!   `"github.com/gcslib/cargo/output"`. The longest start of the path the
//!   host knows as a module's name is the module.
//!
//! Paths that lead to one directory, however they are written, give one
//! unit.
//!
//! # Reading and parsing
//!
//! Files are read and parsed through the engine's questions: see
//! [`files`](crate::files). Loading asks for them in the order it finds
//! them, so that files and units get the same identifiers whatever runs
//! the parsing. The files of a directory are read and parsed as a set of
//! jobs, which run on the host's threads if it gives a way to run them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gcsl2_check::{Modules, Unit, UnitFile, UnitId};
use gcsl2_diagnostics::{Diagnostic, FileId, Span, TextRange};
use gcsl2_engine::Jobs;
use gcsl2_syntax::ast::{Import, ImportPath, StringPart};

use crate::files::{Entries, Front, Listing, Parsed, Source, Text, io_error};
use crate::host::{DirEntry, FileKind, Host, Options, normalize};

/// A program, loaded: its units, where its imports lead, the file run and
/// its unit, and the problems found loading it.
pub(crate) struct Loaded {
    pub(crate) modules: Modules,
    pub(crate) entry: UnitId,
    pub(crate) file: FileId,
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// What the loader keeps about a unit, to follow its imports.
struct UnitInfo {
    /// The top of the module its unquoted paths start at, if it is in one.
    top: Option<PathBuf>,
    /// The path of each of its files.
    paths: Vec<PathBuf>,
}

struct Loader<'a> {
    front: &'a Front,
    jobs: &'a dyn Jobs,
    host: &'a dyn Host,
    options: &'a Options,
    modules: Modules,
    diagnostics: Vec<Diagnostic>,
    /// The unit of each directory loaded, by its path.
    dir_units: HashMap<PathBuf, UnitId>,
    /// The unit of each file loaded to stand alone, by its path.
    file_units: HashMap<PathBuf, UnitId>,
    /// The unit of each added extension's prelude, by the extension's
    /// place in the options.
    preludes: HashMap<usize, UnitId>,
    /// What is kept about each unit, by its identifier's order.
    info: Vec<UnitInfo>,
    /// The units whose imports are still to be followed.
    pending: Vec<UnitId>,
}

/// Loads the program whose file run is at `path`, asking `front` for its
/// files, and parsing many at once as jobs that `jobs` runs.
///
/// # Errors
///
/// If the file at `path` cannot be read.
pub(crate) fn load(front: &Front, jobs: &dyn Jobs, path: &Path) -> std::io::Result<Loaded> {
    let path = normalize(path);
    // Read first, so that a file that cannot be read is reported as such.
    if let Err(error) = front.ask(&Text(Source::Path(path.clone()))) {
        return Err(io_error(&error));
    }
    let env = front.env();
    let mut loader = Loader {
        front,
        jobs,
        host: &*env.host,
        options: &env.options,
        modules: Modules::new(),
        diagnostics: Vec::new(),
        dir_units: HashMap::new(),
        file_units: HashMap::new(),
        preludes: HashMap::new(),
        info: Vec::new(),
        pending: Vec::new(),
    };
    let name = file_name(&path);
    // A file the language has no extension for runs as a `.gcsl` file.
    let kind = loader.options.kind_of(&name).unwrap_or(FileKind {
        extension: None,
        member: true,
    });
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let top = loader.find_top(&dir);
    let entry = match &top {
        Some(_) if kind.member => loader.load_dir(&dir),
        _ => loader.load_alone(&path, top),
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
    Ok(Loaded {
        modules: loader.modules,
        entry,
        file,
        diagnostics: loader.diagnostics,
    })
}

/// The last segment of `path`, as text.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

impl Loader<'_> {
    /// What the directory at `path` holds, or `None` if it cannot be
    /// read.
    fn entries(&self, path: &Path) -> Option<Arc<[DirEntry]>> {
        self.front.ask(&Entries(path.to_path_buf()))
    }

    /// The marker files in the directory at `path`, in order.
    fn markers(&self, path: &Path) -> Vec<String> {
        self.front.ask(&Listing(path.to_path_buf())).markers.clone()
    }

    /// The top of the module the directory at `path` is in: the nearest
    /// directory, at or above it, with a marker file.
    fn find_top(&self, path: &Path) -> Option<PathBuf> {
        crate::files::find_top(self.front, path)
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
            let prelude = kind.extension.and_then(|index| self.prelude(index));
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
        let parse = self.front.ask(&Parsed(file));
        let unit = self.modules.add(Unit {
            name,
            files: vec![UnitFile {
                file,
                parse: (*parse).clone(),
                prelude: None,
            }],
            parent: None,
            directory: false,
        });
        self.info.push(UnitInfo {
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
            files,
            parent: None,
            directory: false,
        });
        self.info.push(UnitInfo {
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
        let listing = self.front.ask(&Listing(path.to_path_buf()));
        let markers = &listing.markers;
        let parent = if markers.is_empty() {
            path.parent().map(|parent| self.load_dir(parent))
        } else {
            None
        };
        let name = match parent {
            Some(parent) if self.modules.unit(parent).parent.is_some() => {
                format!("{}/{}", self.modules.unit(parent).name, file_name(path))
            }
            Some(_) => file_name(path),
            None => self.host.display(path),
        };
        // The marker first, then the rest by name.
        let members: Vec<(PathBuf, FileKind)> = listing
            .members
            .iter()
            .map(|(name, kind)| (path.join(name), *kind))
            .collect();
        let (files, paths) = self.add_files(&members);
        if markers.len() > 1 {
            self.report_markers(&files, &paths, markers);
        }
        let top = if markers.is_empty() {
            parent.and_then(|parent| self.info[parent.index()].top.clone())
        } else {
            Some(path.to_path_buf())
        };
        let unit = self.modules.add(Unit {
            name,
            files,
            parent,
            directory: true,
        });
        self.info.push(UnitInfo { top, paths });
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
        for (file, file_path) in files {
            let imports: Vec<Import> = file
                .parse
                .syntax()
                .descendants()
                .filter_map(Import::cast)
                .collect();
            for import in imports {
                let Some(path) = import.path() else {
                    continue;
                };
                let span = Span::new(file.file, path.syntax().text_range());
                if let Some(target) = self.resolve(unit, &file_path, &path, span) {
                    self.modules.set_target(span, target);
                }
            }
        }
    }

    /// The unit that `path`, written at `span` in the file at `file_path`
    /// of unit `unit`, leads to, loading it; `None`, having reported it,
    /// if it leads to none.
    fn resolve(
        &mut self,
        unit: UnitId,
        file_path: &Path,
        path: &ImportPath,
        span: Span,
    ) -> Option<UnitId> {
        if let Some(text) = path.unquoted() {
            return self.resolve_unquoted(unit, &text, span);
        }
        let string = path.string()?;
        let mut text = String::new();
        for part in string.parts() {
            match part {
                StringPart::Text(token) => text.push_str(token.text()),
                StringPart::Interpolation(interpolation) => {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "a path cannot interpolate",
                            Span::new(span.file, interpolation.syntax().text_range()),
                        )
                        .with_note("what an import leads to is found before the program runs"),
                    );
                    return None;
                }
            }
        }
        if text == "." || text == ".." || text.starts_with("./") || text.starts_with("../") {
            let base = file_path.parent().unwrap_or(Path::new(""));
            return self.resolve_relative(&normalize(&base.join(&text)), &text, span);
        }
        self.resolve_module(unit, &text, span)
    }

    /// The unit an unquoted path leads to, from the top of unit `unit`'s
    /// module.
    fn resolve_unquoted(&mut self, unit: UnitId, text: &str, span: Span) -> Option<UnitId> {
        let Some(top) = self.info[unit.index()].top.clone() else {
            self.diagnostics.push(
                Diagnostic::error("this file is in no module, so it cannot name one of its directories", span)
                    .with_note("an unquoted path starts at the top of the importing file's module, the directory with its `mod.gcsl`")
                    .with_help("to name a place relative to this file, quote it, as in `\"./util.gcsl\"`"),
            );
            return None;
        };
        if text.contains('*') {
            self.diagnostics.push(
                Diagnostic::error(
                    "importing many directories at once is not available yet",
                    span,
                )
                .with_note("a path names one directory"),
            );
            return None;
        }
        match self.walk(&top, text.split('/')) {
            Ok(dir) => Some(self.load_dir(&dir)),
            Err(reached) => {
                // Old GCSL wrote paths with dots.
                if !text.contains('/')
                    && text.contains('.')
                    && self.walk(&top, text.split('.')).is_ok()
                {
                    let fixed = text.replace('.', "/");
                    self.diagnostics.push(
                        Diagnostic::error(
                            format!("there is no directory `{text}` in this module"),
                            span,
                        )
                        .with_note("a path's directories are separated by `/`; a dot is part of a directory's name")
                        .with_suggestion(format!("to name `{fixed}`, use `/`"), span, fixed),
                    );
                    return None;
                }
                let missing: Vec<&str> = text.split('/').take(reached + 1).collect();
                self.diagnostics.push(
                    Diagnostic::error(
                        format!(
                            "there is no directory `{}` in this module",
                            missing.join("/")
                        ),
                        span,
                    )
                    .with_note(format!(
                        "an unquoted path starts at the top of the module, `{}`",
                        self.host.display(&top)
                    )),
                );
                None
            }
        }
    }

    /// The directory that `segments` lead to from the directory at `from`,
    /// each segment exactly a directory's name; the number of the first
    /// segment that leads nowhere, if one does.
    fn walk<'s>(
        &self,
        from: &Path,
        segments: impl Iterator<Item = &'s str>,
    ) -> Result<PathBuf, usize> {
        let mut dir = from.to_path_buf();
        for (index, segment) in segments.enumerate() {
            let segment = segment.trim_matches('`');
            let found = !segment.is_empty()
                && segment != "."
                && segment != ".."
                && self.entries(&dir).is_some_and(|entries| {
                    entries
                        .iter()
                        .any(|entry| entry.is_dir && entry.name == segment)
                });
            if !found {
                return Err(index);
            }
            dir.push(segment);
        }
        Ok(dir)
    }

    /// The unit a quoted path relative to the importing file leads to: a
    /// directory of a module, or a file, which stands alone.
    fn resolve_relative(&mut self, path: &Path, text: &str, span: Span) -> Option<UnitId> {
        if self.host.read_file(path).is_ok() {
            let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
            let top = self.find_top(&dir);
            return Some(self.load_alone(path, top));
        }
        if self.entries(path).is_none() {
            self.diagnostics.push(Diagnostic::error(
                format!("there is no file or directory `{text}`"),
                span,
            ));
            return None;
        }
        if self.find_top(path).is_none() {
            self.diagnostics.push(
                Diagnostic::error(format!("`{text}` is in no module"), span)
                    .with_note("neither it nor any directory above it has a marker file, such as `mod.gcsl`")
                    .with_help("to make it a module, add a `mod.gcsl` to it, which can be empty"),
            );
            return None;
        }
        Some(self.load_dir(path))
    }

    /// The unit a quoted path naming another module leads to.
    fn resolve_module(&mut self, unit: UnitId, text: &str, span: Span) -> Option<UnitId> {
        let importer = self.info[unit.index()].top.clone();
        let segments: Vec<&str> = text.split('/').collect();
        for length in (1..=segments.len()).rev() {
            let name = segments[..length].join("/");
            let Some(top) = self.host.find_module(&name, importer.as_deref()) else {
                continue;
            };
            let top = normalize(&top);
            if self.markers(&top).is_empty() {
                self.diagnostics.push(
                    Diagnostic::error(format!("the module `{name}` has no marker file"), span)
                        .with_note(format!(
                            "it was found at `{}`, which holds no `mod.gcsl`",
                            self.host.display(&top)
                        )),
                );
                return None;
            }
            return match self.walk(&top, segments[length..].iter().copied()) {
                Ok(dir) => Some(self.load_dir(&dir)),
                Err(reached) => {
                    let missing = segments[length..length + reached + 1].join("/");
                    self.diagnostics.push(Diagnostic::error(
                        format!("the module `{name}` has no directory `{missing}`"),
                        span,
                    ));
                    None
                }
            };
        }
        self.diagnostics.push(
            Diagnostic::error(format!("there is no module named `{text}`"), span)
                .with_note("a quoted path that does not start with `./` or `../` names a module, which the host finds"),
        );
        None
    }
}
