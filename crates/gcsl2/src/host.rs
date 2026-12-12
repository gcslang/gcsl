//! How a program that embeds GCSL gives it files, modules and extensions.
//!
//! **This interface is provisional.** How a host supplies modules and
//! registers its extensions belongs to the embedding API, which is not
//! designed yet. It is the least that running a module needs, and will
//! change.
//!
//! A [`Files`] implementation reads files and directories, and finds a module that a
//! quoted path names, such as `"github.com/gcslib/ppk"`. The language
//! never touches the disk itself: the `gcsl2` command gives it a host that
//! reads the disk, and tests give it a [`MemoryHost`]. Paths are a host's
//! own: the language only joins them, and takes them apart, with `/`.
//!
//! [`Options`] says which file extensions the language reads, beyond
//! `.gcsl` and `.gcsls`, each with the prelude its files get, and whether
//! they are members of their directory, as `.gcsl` files are, or stand
//! alone, as `.gcsls` scripts do: see [`Extension`].

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Bound;
use std::path::{Component, Path, PathBuf};

/// What a directory holds: one of its entries.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DirEntry {
    /// Its name, without the directory's path.
    pub name: String,
    /// Whether it is a directory, rather than a file.
    pub is_dir: bool,
}

/// Where a program's files come from. This interface is provisional.
///
/// Files can be read on several threads at once, those of the host's jobs,
/// so a host is shared between threads. Each method answers at once from
/// what the host has: see [`gcsl2_engine`] on waiting for the host.
pub trait Files: Send + Sync {
    /// The entries of the directory at `path`.
    ///
    /// # Errors
    ///
    /// If it cannot be read, as when there is none.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>>;

    /// The text of the file at `path`.
    ///
    /// # Errors
    ///
    /// If it cannot be read, as when there is none.
    fn read_file(&self, path: &Path) -> io::Result<String>;

    /// The top directory of the module that `name`, a quoted path that is
    /// not relative, names, as `github.com/gcslib/ppk` does, for a file of
    /// the module whose top is `importer`, or of no module if it is
    /// `None`; `None` if the host has no such module.
    fn find_module(&self, name: &str, importer: Option<&Path>) -> Option<PathBuf>;

    /// The top directory of this host's replacement for the standard
    /// module `name`. The replacement applies throughout the program.
    fn replace_standard(&self, _name: &str) -> Option<PathBuf> {
        None
    }

    /// How diagnostics name the file at `path`.
    fn display(&self, path: &Path) -> String {
        path.display().to_string()
    }
}

/// A file extension a host adds, as `jig` for `.jig` files.
#[derive(Clone, Debug)]
pub struct Extension {
    /// The extension, without its dot.
    pub name: String,
    /// The prelude its files get, as GCSL: every public name it declares,
    /// they see. `None` for none beyond the language's own.
    pub prelude: Option<String>,
    /// Whether its files are members of their directory, as `.gcsl` files
    /// are, whose scope a module merges, rather than standing alone, as
    /// `.gcsls` scripts do. A marker file can have it only if they are.
    pub member: bool,
}

/// The extensions a host adds. This interface is provisional.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The extensions added, beyond `.gcsl` and `.gcsls`.
    pub extensions: Vec<Extension>,
    /// Show library source and trace steps in runtime failure diagnostics.
    pub library_trace: bool,
}

impl Options {
    /// Options with no extensions beyond the language's own.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `extension`.
    #[must_use]
    pub fn with_extension(mut self, extension: Extension) -> Self {
        self.extensions.push(extension);
        self
    }

    /// Shows the full library trace in runtime failure diagnostics.
    #[must_use]
    pub fn with_library_trace(mut self) -> Self {
        self.library_trace = true;
        self
    }

    /// What a file named `name` is, by its extension: `None` if the
    /// language does not read it.
    pub(crate) fn kind_of(&self, name: &str) -> Option<FileKind> {
        let (_, extension) = name.rsplit_once('.')?;
        match extension {
            "gcsl" => Some(FileKind {
                extension: None,
                member: true,
            }),
            "gcsls" => Some(FileKind {
                extension: None,
                member: false,
            }),
            _ => self
                .extensions
                .iter()
                .position(|added| added.name == extension)
                .map(|index| FileKind {
                    extension: Some(index),
                    member: self.extensions[index].member,
                }),
        }
    }

    /// Whether a file named `name` is a marker file: `mod` or `MOD`, with
    /// an extension whose files are members of their directory.
    pub(crate) fn is_marker(&self, name: &str) -> bool {
        let Some((stem, _)) = name.rsplit_once('.') else {
            return false;
        };
        matches!(stem, "mod" | "MOD") && self.kind_of(name).is_some_and(|kind| kind.member)
    }
}

/// What a file is, by its extension.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FileKind {
    /// The extension a host added, by its place in [`Options`], if it is
    /// not one of the language's own.
    pub(crate) extension: Option<usize>,
    /// Whether the file is a member of its directory.
    pub(crate) member: bool,
}

/// A host whose files are held in memory, for tests and for programs that
/// make their files themselves.
#[derive(Clone, Debug, Default)]
pub struct MemoryHost {
    files: BTreeMap<PathBuf, String>,
    modules: BTreeMap<String, PathBuf>,
    replacements: BTreeMap<String, PathBuf>,
}

impl MemoryHost {
    /// A host with no files.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file at `path`, with the directories it is in.
    #[must_use]
    pub fn with_file(mut self, path: impl Into<PathBuf>, text: impl Into<String>) -> Self {
        self.files.insert(normalize(&path.into()), text.into());
        self
    }

    /// Makes `name`, as a quoted path, name the module whose top is the
    /// directory at `path`.
    #[must_use]
    pub fn with_module(mut self, name: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        self.modules.insert(name.into(), normalize(&path.into()));
        self
    }

    /// Uses the module at `path` in place of the standard module `name`.
    #[must_use]
    pub fn with_standard_replacement(
        mut self,
        name: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> Self {
        self.replacements
            .insert(name.into(), normalize(&path.into()));
        self
    }
}

impl Files for MemoryHost {
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let path = normalize(path);
        let mut files = BTreeSet::new();
        let mut dirs = BTreeSet::new();
        for (name, is_dir) in children(&self.files, &path) {
            if is_dir {
                dirs.insert(name.into_owned());
            } else {
                files.insert(name.into_owned());
            }
        }
        if files.is_empty() && dirs.is_empty() {
            return Err(io::Error::new(io::ErrorKind::NotFound, "no such directory"));
        }
        Ok(dirs
            .into_iter()
            .map(|name| DirEntry { name, is_dir: true })
            .chain(files.into_iter().map(|name| DirEntry {
                name,
                is_dir: false,
            }))
            .collect())
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        self.files
            .get(&normalize(path))
            .cloned()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no such file"))
    }

    fn find_module(&self, name: &str, _importer: Option<&Path>) -> Option<PathBuf> {
        self.modules.get(name).cloned()
    }

    fn replace_standard(&self, name: &str) -> Option<PathBuf> {
        self.replacements.get(name).cloned()
    }
}

/// The direct entries implied by files below a directory. Several files
/// may imply the same subdirectory. A path sorts before its descendants,
/// which are contiguous because paths are ordered by component.
pub(crate) fn children<'a, T>(
    files: &'a BTreeMap<PathBuf, T>,
    path: &'a Path,
) -> impl Iterator<Item = (Cow<'a, str>, bool)> {
    files
        .range::<Path, _>((Bound::Included(path), Bound::Unbounded))
        .map(|(file, _)| file)
        .take_while(move |file| file.starts_with(path))
        .filter_map(move |file| {
            let mut parts = file.strip_prefix(path).ok()?.components();
            // A root or a leading `..` is not a child of the current
            // directory, even though every path starts with the empty path.
            let Component::Normal(name) = parts.next()? else {
                return None;
            };
            Some((name.to_string_lossy(), parts.next().is_some()))
        })
}

/// Normalize a path without reading anything. A `..` cancels a name,
/// stops at a root, and otherwise remains part of a relative path.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if normal.file_name().is_some() {
                    normal.pop();
                } else if !normal.has_root() {
                    normal.push(component);
                }
            }
            component => normal.push(component),
        }
    }
    normal
}
