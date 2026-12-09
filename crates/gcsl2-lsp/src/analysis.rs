//! The checker used by the editor. Each job sees one set of open documents.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use gcsl2::diagnostics::{Applicability, FileId, Severity, Span};
use gcsl2::{
    DirEntry, Files, Options, Sequential, SourceMap, Target, check_file, check_module, classify,
};
use gcsl2_syntax::{Parse, SyntaxNode};
use lsp_types::{
    Diagnostic, DiagnosticRelatedInformation, DiagnosticSeverity, Location, TextEdit, Uri,
};

use crate::source::{Encoding, Lines, file_path, file_uri};

#[derive(Clone)]
pub(crate) struct Document {
    pub(crate) uri: Uri,
    pub(crate) text: Arc<str>,
    pub(crate) version: i32,
    syntax: Arc<OnceLock<Parse>>,
}

impl Document {
    pub(crate) fn new(uri: Uri, text: String, version: i32) -> Self {
        Self {
            uri,
            text: text.into(),
            version,
            syntax: Arc::default(),
        }
    }

    pub(crate) fn syntax(&self) -> SyntaxNode {
        self.syntax
            .get_or_init(|| gcsl2_syntax::parse(FileId::from_index(0), &self.text))
            .syntax()
    }
}

pub(crate) type Documents = BTreeMap<PathBuf, Document>;

pub(crate) struct Job {
    pub(crate) revision: u64,
    pub(crate) paths: BTreeSet<PathBuf>,
    pub(crate) documents: Documents,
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

/// An open buffer takes precedence over disk, including a new file that
/// needs to take part in a module before its first save.
pub(crate) struct EditorHost {
    disk: Arc<dyn Files>,
    documents: Documents,
}

impl EditorHost {
    pub(crate) fn new(disk: Arc<dyn Files>, documents: Documents) -> Self {
        Self { disk, documents }
    }

    pub(crate) fn document(&self, path: &Path) -> Option<&Document> {
        self.documents.get(path)
    }
}

impl Files for EditorHost {
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let mut entries = self.disk.read_dir(path)?;
        for open in self
            .documents
            .keys()
            .filter(|open| open.parent() == Some(path))
        {
            let Some(name) = open.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if entries.iter().all(|entry| entry.name != name) {
                entries.push(DirEntry {
                    name: name.to_owned(),
                    is_dir: false,
                });
            }
        }
        Ok(entries)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        self.document(path).map_or_else(
            || self.disk.read_file(path),
            |document| Ok(document.text.to_string()),
        )
    }

    fn find_module(&self, name: &str, importer: Option<&Path>) -> Option<PathBuf> {
        self.disk.find_module(name, importer)
    }

    fn replace_standard(&self, name: &str) -> Option<PathBuf> {
        self.disk.replace_standard(name)
    }

    fn display(&self, path: &Path) -> String {
        let uri = self
            .document(path)
            .map(|document| document.uri.clone())
            .or_else(|| file_uri(path));
        uri.map_or_else(|| path.display().to_string(), |uri| uri.as_str().to_owned())
    }
}

pub(crate) fn check(
    disk: Arc<dyn Files>,
    job: Job,
    encoding: Encoding,
    related_information: bool,
) -> Reports {
    let mut reports = Reports::new();
    let host = Arc::new(EditorHost::new(disk, job.documents));
    let options = Options::new();
    let mut checked_modules = BTreeSet::new();
    for path in job.paths {
        let mut sources = SourceMap::new();
        let diagnostics = match classify(host.clone(), &options, &path) {
            Ok(Target::Member { top, .. }) => {
                if !checked_modules.insert(top.clone()) {
                    continue;
                }
                check_module(&mut sources, host.clone(), &options, &Sequential, &top)
                    .map(|checked| checked.diagnostics)
            }
            Ok(Target::Alone { .. }) => {
                check_file(&mut sources, host.clone(), &options, &Sequential, &path)
                    .map(|checked| checked.diagnostics)
            }
            Err(error) => Err(error),
        };
        match diagnostics {
            Ok(diagnostics) => add_reports(
                &mut reports,
                &sources,
                diagnostics,
                encoding,
                related_information,
            ),
            Err(error) => {
                if let Some(document) = host.document(&path) {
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
