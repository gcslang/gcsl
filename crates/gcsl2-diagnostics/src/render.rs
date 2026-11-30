//! Showing diagnostics in a terminal.

use annotate_snippets::renderer::DecorStyle;
use annotate_snippets::{AnnotationKind, Group, Level, Renderer, Snippet};

use crate::{Diagnostic, FileId, Label, Severity, SourceMap};

/// Whether rendered diagnostics use terminal colours.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Colour {
    /// Plain text.
    Never,
    /// ANSI colours.
    Always,
}

/// Renders `diagnostics` as text for a terminal, each followed by a blank
/// line.
pub fn render(diagnostics: &[Diagnostic], sources: &SourceMap, colour: Colour) -> String {
    let renderer = match colour {
        Colour::Never => Renderer::plain(),
        Colour::Always => Renderer::styled(),
    }
    .decor_style(DecorStyle::Unicode);

    let mut out = String::new();
    for diagnostic in diagnostics {
        out.push_str(&renderer.render(&[group(diagnostic, sources)]));
        out.push_str("\n\n");
    }
    out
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
    std::iter::once(&diagnostic.primary).chain(&diagnostic.secondary)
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

        let text = render(&[diagnostic], &sources, Colour::Never);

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
}
