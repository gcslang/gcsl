//! File URIs and positions in editor buffers.

use std::path::{Path, PathBuf};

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
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    pub(crate) fn new(text: &'a str) -> Self {
        let mut starts = vec![0];
        let mut bytes = text.bytes().enumerate().peekable();
        while let Some((offset, byte)) = bytes.next() {
            match byte {
                b'\r' if bytes.peek().is_some_and(|&(_, next)| next == b'\n') => {
                    bytes.next();
                    starts.push(offset + 2);
                }
                b'\r' | b'\n' => starts.push(offset + 1),
                _ => {}
            }
        }
        Self { text, starts }
    }

    pub(crate) fn offset(&self, position: Position, encoding: Encoding) -> Option<usize> {
        let start = *self.starts.get(position.line as usize)?;
        let end = self
            .starts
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
        let line = self.starts.partition_point(|&start| start <= offset) - 1;
        let prefix = self.text[self.starts[line]..offset].trim_end_matches(['\r', '\n']);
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
