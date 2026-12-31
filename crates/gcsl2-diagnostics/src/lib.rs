//! What GCSL 2 reports about a program, and where.
//!
//! Every stage of the language reports problems as [`Diagnostic`]s that point
//! into source text through [`Span`]s. A [`SourceMap`] owns that text. The
//! model is independent of how it is shown. [`render()`] shows diagnostics in a
//! terminal, and other consumers, such as an editor, can read them directly.
//! A diagnostic can carry [`Suggestion`]s: fixes precise enough for an editor
//! or a tool to apply on its own.

mod render;

use std::sync::Arc;

pub use render::{Color, display, render};
pub use text_size::{TextRange, TextSize};

/// Identifies a file in a [`SourceMap`]. Files are ordered as they were
/// added.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct FileId(u32);

impl FileId {
    /// The identifier that the file added to a [`SourceMap`] after `index`
    /// others gets: for a program that gives files their identifiers before
    /// it adds them, in the same order.
    pub fn from_index(index: u32) -> Self {
        Self(index)
    }

    /// How many files were added to its [`SourceMap`] before it.
    pub fn index(self) -> u32 {
        self.0
    }
}

/// A file's name and text.
#[derive(Clone, Debug)]
pub struct SourceFile {
    name: String,
    text: Arc<str>,
}

impl SourceFile {
    /// The name the file is shown by.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The file's text.
    pub fn text(&self) -> &Arc<str> {
        &self.text
    }
}

/// The source text that spans point into.
#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    files: Vec<SourceFile>,
}

impl SourceMap {
    /// An empty source map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a file and returns its identifier.
    ///
    /// # Panics
    ///
    /// If the map already holds `u32::MAX` files.
    pub fn add(&mut self, name: impl Into<String>, text: impl Into<Arc<str>>) -> FileId {
        let id = FileId(u32::try_from(self.files.len()).expect("too many source files"));
        self.files.push(SourceFile {
            name: name.into(),
            text: text.into(),
        });
        id
    }

    /// How many files it holds.
    pub fn len(&self) -> usize {
        self.files.len()
    }

    /// Whether it holds no files.
    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    /// The file `id` identifies.
    ///
    /// # Panics
    ///
    /// If `id` was not returned by this map.
    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }
}

/// A range of text in a file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Span {
    /// The file the range is in.
    pub file: FileId,
    /// The range, in bytes.
    pub range: TextRange,
}

impl Span {
    /// A span of `range` in `file`.
    pub fn new(file: FileId, range: TextRange) -> Self {
        Self { file, range }
    }

    /// The smallest span covering both `self` and `other`, which must be in
    /// the same file.
    pub fn cover(self, other: Span) -> Span {
        debug_assert_eq!(self.file, other.file, "spans in different files");
        Span::new(self.file, self.range.cover(other.range))
    }
}

pub use langwright_source::{Applicability, Severity};
/// A Diagnostic using program-relative spans.
pub type Diagnostic = langwright_source::Diagnostic<Span>;
/// A Edit using program-relative spans.
pub type Edit = langwright_source::Edit<Span>;
/// A Suggestion using program-relative spans.
pub type Suggestion = langwright_source::Suggestion<Span>;
/// A Label using program-relative spans.
pub type Label = langwright_source::Label<Span>;
