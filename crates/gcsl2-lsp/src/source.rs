//! File URIs and positions in editor buffers.

use std::ops::Range as Bytes;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gcsl2::diagnostics::TextRange;
use lsp_types::{Position, PositionEncodingKind, Range, Uri};
use url::Url;

pub(crate) fn file_path(uri: &Uri) -> Option<PathBuf> {
    Url::parse(uri.as_str()).ok()?.to_file_path().ok()
}

pub(crate) fn file_uri(path: &Path) -> Option<Uri> {
    Url::from_file_path(path).ok()?.as_str().parse().ok()
}

#[derive(Clone, Copy)]
pub(crate) enum Encoding {
    Utf8,
    Utf16,
}

impl Encoding {
    pub(crate) fn kind(self) -> PositionEncodingKind {
        match self {
            Self::Utf8 => PositionEncodingKind::UTF8,
            Self::Utf16 => PositionEncodingKind::UTF16,
        }
    }
}

pub(crate) struct Lines<'a> {
    text: &'a str,
    index: LineIndex,
}

/// Line starts shared by requests on the same immutable document.
#[derive(Clone)]
pub(crate) struct LineIndex(Arc<Vec<usize>>);

impl LineIndex {
    pub(crate) fn new(text: &str) -> Self {
        let mut starts = vec![0];
        Self::scan(&mut starts, 0, text);
        Self(Arc::new(starts))
    }

    fn scan(starts: &mut Vec<usize>, base: usize, text: &str) {
        let mut bytes = text.bytes().enumerate().peekable();
        while let Some((offset, byte)) = bytes.next() {
            match byte {
                b'\r' if bytes.peek().is_some_and(|&(_, next)| next == b'\n') => {
                    bytes.next();
                    starts.push(base + offset + 2);
                }
                b'\r' | b'\n' => starts.push(base + offset + 1),
                _ => {}
            }
        }
    }

    pub(crate) fn lines<'a>(&self, text: &'a str) -> Lines<'a> {
        Lines {
            text,
            index: self.clone(),
        }
    }

    /// The next edit's coordinates refer to the text after this edit.
    /// Rescan the touched lines, including the previous line since a
    /// newly inserted LF can turn a preceding CR into a CRLF.
    pub(crate) fn replace(&mut self, text: &mut String, range: Bytes<usize>, replacement: &str) {
        let starts = Arc::make_mut(&mut self.0);
        let first = starts
            .partition_point(|&pos| pos <= range.start)
            .saturating_sub(2);
        let after = starts.partition_point(|&pos| pos <= range.end);
        let start = starts[first];
        let shift = |old: usize| old - range.len() + replacement.len();
        let end = shift(starts.get(after).copied().unwrap_or(text.len()));
        text.replace_range(range.clone(), replacement);
        let mut new = Vec::new();
        Self::scan(&mut new, start, &text[start..end]);
        // The scan includes the newline before the first untouched line.
        let resume = (after + 1).min(starts.len());
        if range.len() != replacement.len() {
            for offset in &mut starts[resume..] {
                *offset = shift(*offset);
            }
        }
        starts.splice(first + 1..resume, new);
    }
}

impl<'a> Lines<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        Self {
            text,
            index: LineIndex::new(text),
        }
    }

    pub(crate) fn offset(&self, position: Position, encoding: Encoding) -> Option<usize> {
        let starts = &self.index.0;
        let start = *starts.get(position.line as usize)?;
        let end = starts
            .get(position.line as usize + 1)
            .copied()
            .unwrap_or(self.text.len());
        let line = self.text[start..end].trim_end_matches(['\r', '\n']);
        let column = position.character as usize;
        match encoding {
            Encoding::Utf8 => {
                let offset = column.min(line.len());
                line.is_char_boundary(offset).then_some(start + offset)
            }
            Encoding::Utf16 => {
                let mut units = 0;
                for (offset, character) in line.char_indices() {
                    if units == column {
                        return Some(start + offset);
                    }
                    units += character.len_utf16();
                    if units > column {
                        return None;
                    }
                }
                Some(start + line.len())
            }
        }
    }

    pub(crate) fn position(&self, offset: usize, encoding: Encoding) -> Position {
        let offset = self.text.floor_char_boundary(offset);
        let starts = &self.index.0;
        let line = starts.partition_point(|&start| start <= offset) - 1;
        let prefix = self.text[starts[line]..offset].trim_end_matches(['\r', '\n']);
        let column = match encoding {
            Encoding::Utf8 => prefix.len(),
            Encoding::Utf16 => prefix.encode_utf16().count(),
        };
        Position::new(line as u32, column as u32)
    }

    pub(crate) fn range(&self, range: TextRange, encoding: Encoding) -> Range {
        Range::new(
            self.position(u32::from(range.start()) as usize, encoding),
            self.position(u32::from(range.end()) as usize, encoding),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rescanned_line_boundaries_match_a_fresh_index() {
        let original = "a\r\n😀\nb\rc\r\n\n";
        let boundaries = (0..=original.len()).filter(|&n| original.is_char_boundary(n));
        let index = LineIndex::new(original);
        for start in boundaries.clone() {
            for end in boundaries.clone().filter(|&end| end >= start) {
                for inserted in ["", "x", "😀", "\r", "\n", "\r\nz\n"] {
                    let mut text = original.to_owned();
                    let mut changed = index.clone();
                    changed.replace(&mut text, start..end, inserted);
                    assert_eq!(
                        changed.0,
                        LineIndex::new(&text).0,
                        "{start}..{end} {inserted:?}"
                    );
                }
            }
        }
        assert_eq!(index.0, LineIndex::new(original).0);
    }
}
