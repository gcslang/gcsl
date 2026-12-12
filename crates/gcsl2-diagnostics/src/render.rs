//! Showing diagnostics in a terminal.

use std::collections::HashMap;
use std::fmt;
use std::ops::Range;

use annotate_snippets::renderer::DecorStyle;
use annotate_snippets::{AnnotationKind, Group, Level, Patch, Renderer, Snippet};

use crate::{Diagnostic, FileId, Label, Severity, SourceMap, Span, Suggestion};

/// Whether rendered diagnostics use terminal colors.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Color {
    /// Plain text.
    Never,
    /// ANSI colors.
    Always,
}

/// Renders `diagnostics` as text for a terminal, each followed by a blank
/// line. Use [`display()`] to write them without collecting the full text.
pub fn render(diagnostics: &[Diagnostic], sources: &SourceMap, color: Color) -> String {
    display(diagnostics, sources, color).to_string()
}

/// Formats the same terminal text as [`render()`], one diagnostic at a time.
pub fn display<'a>(
    diagnostics: &'a [Diagnostic],
    sources: &'a SourceMap,
    color: Color,
) -> impl fmt::Display + 'a {
    fmt::from_fn(move |out| {
        let mut snippets = Snippets {
            sources,
            lines: HashMap::new(),
        };
        snippets.render(diagnostics, color, out)
    })
}

/// The snippet renderer builds a source map for each snippet it receives.
/// Index a file's lines once per report and give it only the lines that
/// can be displayed. Leave unrelated files in the source map untouched.
struct Snippets<'a> {
    sources: &'a SourceMap,
    lines: HashMap<FileId, Vec<usize>>,
}

/// Whole lines covering all annotations or edits in one snippet.
struct Window<'a> {
    path: &'a str,
    text: &'a str,
    line: usize,
    offset: usize,
}

impl<'a> Window<'a> {
    fn snippet<T: Clone>(&self) -> Snippet<'a, T> {
        Snippet::source(self.text)
            .path(self.path)
            .line_start(self.line)
    }

    fn range(&self, span: Span) -> Range<usize> {
        usize::from(span.range.start()) - self.offset..usize::from(span.range.end()) - self.offset
    }
}

impl<'a> Snippets<'a> {
    fn window(&mut self, span: Span) -> Window<'a> {
        let source = self.sources.file(span.file);
        let text = &**source.text();
        let lines = self.lines.entry(span.file).or_insert_with(|| {
            std::iter::once(0)
                .chain(text.match_indices('\n').map(|(at, _)| at + 1))
                .collect()
        });
        // Keep the preceding line. An empty marker at the start of a
        // line counts the preceding newline differently for gutter width,
        // and EOF after a newline points into the last physical line.
        let first = lines
            .partition_point(|&at| at <= usize::from(span.range.start()))
            .saturating_sub(2);
        let after = lines.partition_point(|&at| at <= usize::from(span.range.end()));
        let offset = lines[first];
        let end = lines.get(after).copied().unwrap_or(text.len());
        Window {
            path: source.name(),
            text: &text[offset..end],
            line: first + 1,
            offset,
        }
    }

    fn render(
        &mut self,
        diagnostics: &'a [Diagnostic],
        color: Color,
        out: &mut impl fmt::Write,
    ) -> fmt::Result {
        let renderer = match color {
            Color::Never => Renderer::plain(),
            Color::Always => Renderer::styled(),
        }
        .decor_style(DecorStyle::Unicode);

        for diagnostic in diagnostics {
            let mut report = vec![self.group(diagnostic)];
            report.extend(
                diagnostic
                    .secondary
                    .iter()
                    .filter(|label| label.related)
                    .map(|label| self.related(label)),
            );
            report.extend(
                diagnostic
                    .suggestions
                    .iter()
                    .map(|suggestion| self.suggested(suggestion)),
            );
            out.write_str(&renderer.render(&report))?;
            out.write_str("\n\n")?;
        }
        Ok(())
    }

    /// A suggestion, shown as the source with its edits made.
    fn suggested(&mut self, suggestion: &'a Suggestion) -> Group<'a> {
        let mut group = Group::with_title(Level::HELP.secondary_title(suggestion.message.as_str()));
        for span in per_file(suggestion.edits.iter().map(|edit| edit.span)) {
            let window = self.window(span);
            let mut snippet = window.snippet();
            for edit in suggestion
                .edits
                .iter()
                .filter(|edit| edit.span.file == span.file)
            {
                snippet = snippet.patch(Patch::new(
                    window.range(edit.span),
                    edit.replacement.as_str(),
                ));
            }
            group = group.element(snippet);
        }
        group
    }

    /// A note that points at a place of its own.
    fn related(&mut self, label: &'a Label) -> Group<'a> {
        let window = self.window(label.span);
        Group::with_title(Level::NOTE.secondary_title(label.message.as_str())).element(
            window
                .snippet()
                .annotation(AnnotationKind::Context.span(window.range(label.span))),
        )
    }

    fn group(&mut self, diagnostic: &'a Diagnostic) -> Group<'a> {
        let level = match diagnostic.severity {
            Severity::Error => Level::ERROR,
            Severity::Warning => Level::WARNING,
        };
        let mut group = Group::with_title(level.primary_title(diagnostic.message.as_str()));

        // One snippet per file, in the order its labels first appear, so that the
        // primary label's file comes first.
        for span in per_file(labels(diagnostic).map(|label| label.span)) {
            let window = self.window(span);
            let mut snippet = window.snippet();
            for label in labels(diagnostic).filter(|label| label.span.file == span.file) {
                let kind = if std::ptr::eq(label, &diagnostic.primary) {
                    AnnotationKind::Primary
                } else {
                    AnnotationKind::Context
                };
                let annotation = kind.span(window.range(label.span));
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
}

/// One covering span per file, ordered by first appearance.
fn per_file(spans: impl Iterator<Item = Span>) -> Vec<Span> {
    let mut files: Vec<Span> = Vec::new();
    for span in spans {
        if let Some(previous) = files.iter_mut().find(|s| s.file == span.file) {
            *previous = previous.cover(span);
        } else {
            files.push(span);
        }
    }
    files
}

fn labels(diagnostic: &Diagnostic) -> impl Iterator<Item = &Label> {
    std::iter::once(&diagnostic.primary)
        .chain(diagnostic.secondary.iter().filter(|label| !label.related))
}

#[cfg(test)]
mod tests {
    use text_size::{TextRange, TextSize};

    use super::*;
    use crate::{Applicability, Edit};

    fn span(file: FileId, start: u32, end: u32) -> Span {
        Span::new(
            file,
            TextRange::new(TextSize::new(start), TextSize::new(end)),
        )
    }

    #[test]
    fn windows_render_like_the_full_files() {
        for ending in ["\n", "\r\n"] {
            let mut sources = SourceMap::new();
            let line = format!("\tgrand café ☕{ending}");
            let width = line.len() as u32;
            let file = sources.add("example", line.repeat(110));
            let other = sources.add("second", format!("{}last", line.repeat(20)));
            let at = |n| span(file, n * width + 1, n * width + 6);
            let second = span(other, 20 * width, 20 * width + 4);
            let mut cases = vec![
                Diagnostic::warning("spelling", at(98))
                    .with_label(at(94), "earlier")
                    .with_label(second, "elsewhere")
                    .with_related(at(103), "later")
                    .with_edits(
                        "replace words",
                        vec![
                            Edit::new(at(96), "longer"),
                            Edit::new(second, "end"),
                            Edit::new(at(98), "new"),
                        ],
                        Applicability::Certain,
                    ),
                Diagnostic::error("multiple lines", span(file, 77 * width + 1, 90 * width)),
            ];
            for n in [0, 1, 9, 10, 99, 100, 110] {
                let empty = span(file, n * width, n * width);
                cases.push(Diagnostic::error("insert", empty).with_suggestion("try", empty, "x"));
            }
            for color in [Color::Never, Color::Always] {
                // Without any line breaks in the index each snippet is
                // the entire file, as when passing it directly.
                let mut full = Snippets {
                    sources: &sources,
                    lines: HashMap::from([(file, vec![0]), (other, vec![0])]),
                };
                let mut expected = String::new();
                full.render(&cases, color, &mut expected).unwrap();
                assert_eq!(render(&cases, &sources, color), expected);
            }
        }
    }

    #[test]
    fn display_writes_individual_diagnostics_and_propagates_write_errors() {
        use std::fmt::Write;

        struct Limited {
            text: String,
            limit: usize,
        }
        impl Write for Limited {
            fn write_str(&mut self, text: &str) -> fmt::Result {
                if self.text.len() + text.len() > self.limit {
                    return Err(fmt::Error);
                }
                self.text.push_str(text);
                Ok(())
            }
        }

        let mut sources = SourceMap::new();
        let file = sources.add("example", "café\r\nx");
        let cases = [
            Diagnostic::warning("first", span(file, 3, 5)),
            Diagnostic::error("second", span(file, 7, 8)),
        ];
        for color in [Color::Never, Color::Always] {
            let first = render(&cases[..1], &sources, color);
            let mut out = Limited {
                text: String::new(),
                limit: first.len(),
            };
            let report = display(&cases, &sources, color);
            assert!(write!(out, "{report}").is_err());
            assert_eq!(out.text, first);
            assert_eq!(
                report.to_string(),
                first + &render(&cases[1..], &sources, color)
            );
        }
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
