//! The checker used by the editor. Each job sees one set of open documents.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant};

use gcsl2::diagnostics::{Applicability, FileId, Severity, Span};
use gcsl2::{Analysis, DirEntry, Files, Options, Session, SourceMap, Target};
use gcsl2_syntax::{Parse, SyntaxNode};
use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location,
    TextDocumentContentChangeEvent, TextEdit, Uri,
};

use crate::source::{Encoding, LineIndex, Lines, file_path, file_uri};

#[derive(Clone)]
pub(crate) struct Document {
    pub(crate) uri: Uri,
    pub(crate) text: Arc<str>,
    pub(crate) version: i32,
    syntax: Arc<OnceLock<Parse>>,
    index: Arc<OnceLock<LineIndex>>,
}

impl Document {
    pub(crate) fn new(uri: Uri, text: String, version: i32) -> Self {
        Self {
            uri,
            text: text.into(),
            version,
            syntax: Arc::default(),
            index: Arc::default(),
        }
    }

    pub(crate) fn syntax(&self) -> SyntaxNode {
        self.parse().syntax()
    }

    pub(crate) fn parse(&self) -> &Parse {
        self.syntax
            .get_or_init(|| gcsl2_syntax::parse(FileId::from_index(0), &self.text))
    }

    pub(crate) fn lines(&self) -> Lines<'_> {
        self.index
            .get_or_init(|| LineIndex::new(&self.text))
            .lines(&self.text)
    }

    /// Apply a whole notification atomically. An invalid range discards
    /// earlier changes in the same batch and leaves the last version live.
    pub(crate) fn changed(
        &self,
        version: i32,
        changes: Vec<TextDocumentContentChangeEvent>,
        encoding: Encoding,
    ) -> Option<Self> {
        let mut text = std::borrow::Cow::Borrowed(self.text.as_ref());
        let mut index = self.index.get().cloned();
        for change in changes {
            if let Some(range) = change.range {
                let current = index.get_or_insert_with(|| LineIndex::new(&text));
                let (start, end) = {
                    let lines = current.lines(&text);
                    (
                        lines.offset(range.start, encoding)?,
                        lines.offset(range.end, encoding)?,
                    )
                };
                if start > end {
                    return None;
                }
                current.replace(text.to_mut(), start..end, &change.text);
            } else {
                text = std::borrow::Cow::Owned(change.text);
                index = None;
            }
        }
        let updated = Self::new(self.uri.clone(), text.into_owned(), version);
        if let Some(index) = index {
            let _ = updated.index.set(index);
        }
        Some(updated)
    }
}

/// One immutable view per revision. Workers can share it across queries
/// until the server accepts a change to an open document.
pub(crate) type Documents = Arc<BTreeMap<PathBuf, Document>>;

pub(crate) struct Job {
    pub(crate) revision: u64,
    pub(crate) paths: BTreeSet<PathBuf>,
    pub(crate) documents: Documents,
    /// Only the current revision lives on the server. Stop between
    /// programs as soon as this job's result could no longer be used.
    pub(crate) current: Weak<()>,
}

pub(crate) type Reports = BTreeMap<String, Vec<Report>>;

pub(crate) struct Report {
    pub(crate) diagnostic: Diagnostic,
    pub(crate) fixes: Vec<Fix>,
}

#[derive(PartialEq)]
pub(crate) struct Fix {
    pub(crate) title: String,
    pub(crate) preferred: bool,
    pub(crate) files: Vec<FixFile>,
}

#[derive(PartialEq)]
pub(crate) struct FixFile {
    pub(crate) uri: Uri,
    pub(crate) path: PathBuf,
    pub(crate) text: Arc<str>,
    pub(crate) edits: Vec<TextEdit>,
}

/// A session provides the file overlay. This adapter only gives the
/// sources their LSP names, preserving the spelling from didOpen.
struct EditorHost {
    disk: Arc<dyn Files>,
    names: BTreeMap<PathBuf, Uri>,
}

pub(crate) fn session(disk: Arc<dyn Files>, documents: &Documents) -> Session {
    let names = documents
        .iter()
        .map(|(path, document)| (path.clone(), document.uri.clone()))
        .collect();
    let mut session = Session::new(Arc::new(EditorHost { disk, names }), &Options::new());
    for (path, document) in documents.iter() {
        session.set_text(path, document.text.clone());
    }
    session
}

impl Files for EditorHost {
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        self.disk.read_dir(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        self.disk.read_file(path)
    }

    fn find_module(&self, name: &str, importer: Option<&Path>) -> Option<PathBuf> {
        self.disk.find_module(name, importer)
    }

    fn replace_standard(&self, name: &str) -> Option<PathBuf> {
        self.disk.replace_standard(name)
    }

    fn display(&self, path: &Path) -> String {
        let uri = self.names.get(path).cloned().or_else(|| file_uri(path));
        uri.map_or_else(|| path.display().to_string(), |uri| uri.as_str().to_owned())
    }
}

#[derive(PartialEq, Eq, Clone)]
pub(crate) enum Program {
    Module(PathBuf),
    File(PathBuf),
}

impl Program {
    pub(crate) fn of(session: &Session, path: &Path) -> io::Result<Self> {
        Ok(match session.classify(path)? {
            Target::Member { top, .. } => Self::Module(top),
            Target::Alone { .. } => Self::File(path.to_owned()),
        })
    }
}

/// Diagnostics and semantic answers for one program at one revision.
/// The two workers can read these concurrently, even during later edits.
pub(crate) struct Snapshot {
    pub(crate) program: Program,
    pub(crate) revision: u64,
    pub(crate) analyzed_at: Instant,
    pub(crate) sources: Arc<SourceMap>,
    pub(crate) analysis: Arc<Analysis>,
}

impl Snapshot {
    pub(crate) fn fresh(&self, revision: u64, watching: bool) -> bool {
        self.revision == revision
            && (watching || self.analyzed_at.elapsed() < Duration::from_secs(1))
    }
}

pub(crate) fn check(
    disk: Arc<dyn Files>,
    job: Job,
    analyzed: Option<Arc<Snapshot>>,
    encoding: Encoding,
    related_information: bool,
) -> Reports {
    let mut reports = Reports::new();
    let classify = session(disk.clone(), &job.documents);
    let mut checked_modules = BTreeSet::new();
    for path in job.paths {
        if job.current.strong_count() == 0 {
            break;
        }
        let program = Program::of(&classify, &path);
        if let Ok(Program::Module(top)) = &program
            && !checked_modules.insert(top.clone())
        {
            continue;
        }
        if let Some(snapshot) = &analyzed
            && snapshot.revision == job.revision
            && program.as_ref().ok() == Some(&snapshot.program)
        {
            add_reports(
                &mut reports,
                &snapshot.sources,
                snapshot.analysis.diagnostics.clone(),
                encoding,
                related_information,
            );
            continue;
        }
        // A check-only session per program bounds the retained source
        // map and checker state when many independent scripts are open.
        let mut checker = session(disk.clone(), &job.documents);
        let diagnostics = program.and_then(|program| match program {
            Program::Module(top) => checker
                .check_module(&crate::jobs::EditorJobs, &top)
                .map(|c| c.diagnostics),
            Program::File(file) => checker
                .check_file(&crate::jobs::EditorJobs, &file)
                .map(|c| c.diagnostics),
        });
        match diagnostics {
            Ok(diagnostics) => add_reports(
                &mut reports,
                &checker.sources(),
                diagnostics,
                encoding,
                related_information,
            ),
            Err(error) => {
                if let Some(document) = job.documents.get(&path) {
                    reports
                        .entry(document.uri.as_str().to_owned())
                        .or_default()
                        .push(Report {
                            diagnostic: Diagnostic {
                                severity: Some(DiagnosticSeverity::ERROR),
                                source: Some("gcsl2".into()),
                                message: format!("Cannot check program: {error}"),
                                ..Default::default()
                            },
                            fixes: Vec::new(),
                        });
                }
            }
        }
    }
    reports
}

fn add_reports(
    reports: &mut Reports,
    sources: &SourceMap,
    diagnostics: Vec<gcsl2::Diagnostic>,
    encoding: Encoding,
    related_information: bool,
) {
    let mut files = HashMap::new();
    let mut location = |span: Span| {
        let file = files.entry(span.file).or_insert_with(|| {
            let file = sources.file(span.file);
            let uri: Uri = file.name().parse().ok()?;
            uri.scheme()
                .is_some_and(|scheme| scheme.as_str().eq_ignore_ascii_case("file"))
                .then(|| (uri, Lines::new(file.text())))
        });
        let (uri, lines) = file.as_ref()?;
        Some(Location::new(
            uri.clone(),
            lines.range(span.range, encoding),
        ))
    };
    for diagnostic in diagnostics {
        let Some(primary) = location(diagnostic.primary.span) else {
            continue;
        };
        let mut message = diagnostic.message;
        append_message(&mut message, &diagnostic.primary.message);
        for note in diagnostic.notes.iter().chain(&diagnostic.help) {
            append_message(&mut message, note);
        }
        let mut related = Vec::new();
        for label in diagnostic.secondary {
            if related_information && let Some(location) = location(label.span) {
                let message = if label.message.is_empty() {
                    "Related location".into()
                } else {
                    label.message
                };
                related.push(DiagnosticRelatedInformation { location, message });
            } else {
                append_message(&mut message, &label.message);
            }
        }
        let fixes = diagnostic.suggestions.into_iter().filter_map(|suggestion| {
            let mut files = BTreeMap::new();
            for edit in suggestion.edits {
                let at = location(edit.span)?;
                let key = at.uri.as_str().to_owned();
                if !files.contains_key(&key) {
                    files.insert(
                        key.clone(),
                        FixFile {
                            path: file_path(&at.uri)?,
                            uri: at.uri,
                            text: sources.file(edit.span.file).text().clone(),
                            edits: Vec::new(),
                        },
                    );
                }
                files
                    .get_mut(&key)?
                    .edits
                    .push(TextEdit::new(at.range, edit.replacement));
            }
            (!files.is_empty()).then(|| Fix {
                title: suggestion.message,
                preferred: suggestion.applicability == Applicability::Certain,
                files: files.into_values().collect(),
            })
        });
        let diagnostic = Diagnostic {
            range: primary.range,
            severity: Some(match diagnostic.severity {
                Severity::Error => DiagnosticSeverity::ERROR,
                Severity::Warning => DiagnosticSeverity::WARNING,
            }),
            source: Some("gcsl2".into()),
            message,
            related_information: (!related.is_empty()).then_some(related),
            ..Default::default()
        };
        let previous = reports.entry(primary.uri.as_str().to_owned()).or_default();
        if let Some(report) = previous
            .iter_mut()
            .find(|report| report.diagnostic == diagnostic)
        {
            for fix in fixes {
                if !report.fixes.contains(&fix) {
                    report.fixes.push(fix);
                }
            }
        } else {
            previous.push(Report {
                diagnostic,
                fixes: fixes.collect(),
            });
        }
    }
}

fn append_message(message: &mut String, part: &str) {
    if !part.is_empty() && part != message {
        message.push('\n');
        message.push_str(part);
    }
}
