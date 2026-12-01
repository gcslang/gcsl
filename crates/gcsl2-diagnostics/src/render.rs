//! Showing diagnostics in a terminal.

use annotate_snippets::renderer::DecorStyle;
use annotate_snippets::{AnnotationKind, Group, Level, Patch, Renderer, Snippet};

use crate::{Diagnostic, FileId, Label, Severity, SourceMap, Suggestion};

/// Whether rendered diagnostics use terminal colors.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Color {
    /// Plain text.
    Never,
    /// ANSI colors.
    Always,
}

/// Renders `diagnostics` as text for a terminal, each followed by a blank
/// line.
pub fn render(diagnostics: &[Diagnostic], sources: &SourceMap, color: Color) -> String {
    let renderer = match color {
        Color::Never => Renderer::plain(),
        Color::Always => Renderer::styled(),
    }
    .decor_style(DecorStyle::Unicode);

    let mut out = String::new();
    for diagnostic in diagnostics {
        let mut report = vec![group(diagnostic, sources)];
        report.extend(
            diagnostic
                .secondary
                .iter()
                .filter(|label| label.related)
                .map(|label| related(label, sources)),
        );
        report.extend(
            diagnostic
                .suggestions
                .iter()
                .map(|suggestion| suggested(suggestion, sources)),
        );
        out.push_str(&renderer.render(&report));
        out.push_str("\n\n");
    }
    out
}

/// A suggestion, shown as the source with its edits made.
fn suggested<'a>(suggestion: &'a Suggestion, sources: &'a SourceMap) -> Group<'a> {
    let mut group = Group::with_title(Level::HELP.secondary_title(suggestion.message.as_str()));
    let mut files: Vec<FileId> = Vec::new();
    for edit in &suggestion.edits {
        if !files.contains(&edit.span.file) {
            files.push(edit.span.file);
        }
    }
    for file in files {
        let source = sources.file(file);
        let mut snippet = Snippet::source(&**source.text()).path(source.name());
        for edit in suggestion
            .edits
            .iter()
            .filter(|edit| edit.span.file == file)
        {
            let range = edit.span.range;
            snippet = snippet.patch(Patch::new(
                range.start().into()..range.end().into(),
                edit.replacement.as_str(),
            ));
        }
        group = group.element(snippet);
    }
    group
}

/// A note that points at a place of its own.
fn related<'a>(label: &'a Label, sources: &'a SourceMap) -> Group<'a> {
    let source = sources.file(label.span.file);
    let range = label.span.range;
    Group::with_title(Level::NOTE.secondary_title(label.message.as_str())).element(
        Snippet::source(&**source.text())
            .path(source.name())
            .annotation(AnnotationKind::Context.span(range.start().into()..range.end().into())),
    )
}

fn group<'a>(diagnostic: &'a Diagnostic, sources: &'a SourceMap) -> Group<'a> {
    let level = match diagnostic.severity {
        Severity::Error => Level::ERROR,
        Severity::Warning => Level::WARNING,
    };
    let mut group = Group::with_title(level.primary_title(diagnostic.message.as_str()));

    // One snippet per file, in the order its labels first appear, so that the
    // primary label's file comes first.
    let mut files: Vec<FileId> = Vec::new();
    for label in labels(diagnostic) {
        if !files.contains(&label.span.file) {
            files.push(label.span.file);
        }
    }
    for file in files {
        let source = sources.file(file);
        let mut snippet = Snippet::source(&**source.text()).path(source.name());
        for label in labels(diagnostic).filter(|label| label.span.file == file) {
            let kind = if std::ptr::eq(label, &diagnostic.primary) {
                AnnotationKind::Primary
            } else {
                AnnotationKind::Context
            };
            let range = label.span.range;
            let annotation = kind.span(range.start().into()..range.end().into());
            snippet = snippet.annotation(if label.message.is_empty() {
                annotation
            } else {
                annotation.label(label.message.as_str())
            });
        }
        group = group.element(snippet);
    }

    for note in &diagnostic.notes {
        group = group.element(Level::NOTE.message(note.as_str()));
    }
    for help in &diagnostic.help {
        group = group.element(Level::HELP.message(help.as_str()));
    }
    group
}

fn labels(diagnostic: &Diagnostic) -> impl Iterator<Item = &Label> {
    std::iter::once(&diagnostic.primary)
        .chain(diagnostic.secondary.iter().filter(|label| !label.related))
}

#[cfg(test)]
mod tests {
    use text_size::{TextRange, TextSize};

    use super::*;
    use crate::Span;

    fn span(file: FileId, start: u32, end: u32) -> Span {
        Span::new(
            file,
            TextRange::new(TextSize::new(start), TextSize::new(end)),
        )
    }

    #[test]
    fn renders_labels_notes_and_help() {
        let mut sources = SourceMap::new();
        let file = sources.add("example", "(1 + 2");
        let diagnostic = Diagnostic::error("expected `)`", span(file, 6, 6))
            .with_primary_label("expected `)` here")
            .with_label(span(file, 0, 1), "to close this")
            .with_note("a note")
            .with_help("some help");

        let text = render(&[diagnostic], &sources, Color::Never);

        assert_eq!(
            text,
            "\
error: expected `)`
  ╭▸ example:1:7
  │
1 │ (1 + 2
  │ ┬     ━ expected `)` here
  │ │
  │ to close this
  │
  ├ note: a note
  ╰ help: some help

"
        );
    }

    #[test]
    fn renders_notes_that_point_into_the_source() {
        let mut sources = SourceMap::new();
        let file = sources.add("example", "x = [1][5]\ny = x + 1");
        let diagnostic = Diagnostic::error("this index is out of range", span(file, 8, 9))
            .with_related(span(file, 15, 16), "`x` was needed here");

        let text = render(&[diagnostic], &sources, Color::Never);

        assert_eq!(
            text,
            "\
error: this index is out of range
  ╭▸ example:1:9
  │
1 │ x = [1][5]
  │         ━
  ╰╴
note: `x` was needed here
  ╭▸ example:2:5
  │
2 │ y = x + 1
  ╰╴    ─

"
        );
    }
}
