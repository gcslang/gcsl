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

/// How serious a diagnostic is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Severity {
    /// The program cannot be run, or running it failed.
    Error,
    /// The program can be run, but something about it is probably wrong.
    Warning,
}

/// A span with an optional message about it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Label {
    /// What the label points at.
    pub span: Span,
    /// What it says about it; empty for none.
    pub message: String,
    /// Whether it is a note of its own, shown after the problem with the
    /// source at its span, such as a step of a failure's trace, rather
    /// than a label in the problem's own snippet.
    pub related: bool,
}

/// A replacement of a span of source text.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Edit {
    /// The text to replace; empty to insert.
    pub span: Span,
    /// What to put in its place.
    pub replacement: String,
}

impl Edit {
    /// Replaces `span` with `replacement`.
    pub fn new(span: Span, replacement: impl Into<String>) -> Self {
        Self {
            span,
            replacement: replacement.into(),
        }
    }
}

/// How sure a [`Suggestion`] is to be what the author meant.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Applicability {
    /// The fix is certainly right: a tool can apply it without asking.
    Certain,
    /// The fix is a likely guess, such as one of several names that could
    /// have been meant: an editor can offer it, but only the author can
    /// choose it.
    Possible,
}

/// A fix made of edits to the source: an editor can offer it as a quick
/// fix, and a tool can apply it if it is [`Applicability::Certain`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Suggestion {
    /// What the fix does.
    pub message: String,
    /// The edits that make it, which do not overlap.
    pub edits: Vec<Edit>,
    /// How sure the fix is.
    pub applicability: Applicability,
}

/// A problem with a program.
///
/// A diagnostic always points at the place most responsible for the problem,
/// its primary label. Secondary labels point at related places, notes add
/// context, help suggests what to do, and suggestions are fixes that can be
/// applied mechanically.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Diagnostic {
    /// How serious it is.
    pub severity: Severity,
    /// A one-line statement of the problem.
    pub message: String,
    /// Where the problem is.
    pub primary: Label,
    /// Related places: labels in the problem's snippet, and notes that
    /// point at places of their own, in order.
    pub secondary: Vec<Label>,
    /// Context that has no place of its own in the source.
    pub notes: Vec<String>,
    /// Advice on fixing the problem.
    pub help: Vec<String>,
    /// Fixes that can be applied mechanically.
    pub suggestions: Vec<Suggestion>,
}

impl Diagnostic {
    /// An error about `span`.
    pub fn error(message: impl Into<String>, span: Span) -> Self {
        Self::new(Severity::Error, message.into(), span)
    }

    /// A warning about `span`.
    pub fn warning(message: impl Into<String>, span: Span) -> Self {
        Self::new(Severity::Warning, message.into(), span)
    }

    fn new(severity: Severity, message: String, span: Span) -> Self {
        Self {
            severity,
            message,
            primary: Label {
                span,
                message: String::new(),
                related: false,
            },
            secondary: Vec::new(),
            notes: Vec::new(),
            help: Vec::new(),
            suggestions: Vec::new(),
        }
    }

    /// Sets the message on the primary label.
    #[must_use]
    pub fn with_primary_label(mut self, message: impl Into<String>) -> Self {
        self.primary.message = message.into();
        self
    }

    /// Adds a secondary label.
    #[must_use]
    pub fn with_label(mut self, span: Span, message: impl Into<String>) -> Self {
        self.secondary.push(Label {
            span,
            message: message.into(),
            related: false,
        });
        self
    }

    /// Adds a note.
    #[must_use]
    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    /// Adds a note that points at `span`, shown with the source there.
    #[must_use]
    pub fn with_related(mut self, span: Span, message: impl Into<String>) -> Self {
        self.secondary.push(Label {
            span,
            message: message.into(),
            related: true,
        });
        self
    }

    /// Adds help.
    #[must_use]
    pub fn with_help(mut self, help: impl Into<String>) -> Self {
        self.help.push(help.into());
        self
    }

    /// Adds a certain fix made of one edit.
    #[must_use]
    pub fn with_suggestion(
        self,
        message: impl Into<String>,
        span: Span,
        replacement: impl Into<String>,
    ) -> Self {
        self.with_edits(
            message,
            vec![Edit::new(span, replacement)],
            Applicability::Certain,
        )
    }

    /// Adds a possible fix made of one edit.
    #[must_use]
    pub fn with_possible_suggestion(
        self,
        message: impl Into<String>,
        span: Span,
        replacement: impl Into<String>,
    ) -> Self {
        self.with_edits(
            message,
            vec![Edit::new(span, replacement)],
            Applicability::Possible,
        )
    }

    /// Adds a fix made of several edits, which must not overlap.
    #[must_use]
    pub fn with_edits(
        mut self,
        message: impl Into<String>,
        edits: Vec<Edit>,
        applicability: Applicability,
    ) -> Self {
        self.suggestions.push(Suggestion {
            message: message.into(),
            edits,
            applicability,
        });
        self
    }

    /// Whether this is an error.
    pub fn is_error(&self) -> bool {
        self.severity == Severity::Error
    }
}
