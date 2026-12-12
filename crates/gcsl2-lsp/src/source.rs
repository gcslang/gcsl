//! File URIs and positions in editor buffers.

use std::borrow::Cow;
use std::cell::Cell;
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
    utf16: Cell<Column>,
}

/// The last boundary converted by this request, never shared across edits.
#[derive(Clone, Copy, Default)]
struct Column {
    start: usize,
    bytes: usize,
    units: usize,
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
            utf16: Cell::default(),
        }
    }

    /// The next edit's coordinates refer to the text after this edit.
    /// When line breaks can change, rescan the touched lines, including
    /// the previous line since a new LF can turn a preceding CR into CRLF.
    pub(crate) fn replace(
        &mut self,
        text: &mut Cow<'_, str>,
        range: Bytes<usize>,
        replacement: &str,
    ) {
        let shift = |old: usize| old - range.len() + replacement.len();
        // Without a line break or a possible CRLF join, only the byte
        // offsets of later lines can change.
        let plain = !replacement.contains(['\r', '\n'])
            && !text[range.clone()].contains(['\r', '\n'])
            && !text[..range.start].ends_with('\r');
        match text {
            Cow::Owned(buffer) => buffer.replace_range(range.clone(), replacement),
            // First edit in the batch. Copy only the retained parts,
            // straight into a buffer large enough for this insertion.
            Cow::Borrowed(old) => {
                let mut buffer = String::with_capacity(shift(old.len()));
                buffer.push_str(&old[..range.start]);
                buffer.push_str(replacement);
                buffer.push_str(&old[range.end..]);
                *text = Cow::Owned(buffer);
            }
        }
        if plain {
            if range.len() == replacement.len() {
                return;
            }
            let after = self.0.partition_point(|&pos| pos <= range.end);
            if after < self.0.len() {
                for offset in &mut Arc::make_mut(&mut self.0)[after..] {
                    *offset = shift(*offset);
                }
            }
            return;
        }
        let starts = Arc::make_mut(&mut self.0);
        let first = starts
            .partition_point(|&pos| pos <= range.start)
            .saturating_sub(2);
        let after = starts.partition_point(|&pos| pos <= range.end);
        let start = starts[first];
        let end = starts.get(after).copied().map_or(text.len(), shift);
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
            utf16: Cell::default(),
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
                let prefix = &line.as_bytes()[..column.min(line.len())];
                if prefix.is_ascii() {
                    return Some(start + prefix.len());
                }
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

    /// Keep rows on the requested lines from a slice sorted by byte offset.
    /// The caller still checks the first and last columns in its encoding.
    pub(crate) fn on_lines<'b, T>(
        &self,
        rows: &'b [T],
        range: Range,
        offset: impl Fn(&T) -> usize,
    ) -> &'b [T] {
        let starts = &self.index.0;
        let Some(&start) = starts.get(range.start.line as usize) else {
            return &[];
        };
        let rows = if start == 0 {
            rows
        } else {
            &rows[rows.partition_point(|row| offset(row) < start)..]
        };
        let after = range
            .end
            .line
            .checked_add(1)
            .and_then(|line| starts.get(line as usize));
        match after {
            Some(&end) => &rows[..rows.partition_point(|row| offset(row) < end)],
            None => rows,
        }
    }

    /// Tokens usually continue on the same line or the one just after
    /// it. Use that locality without walking over long gaps or assuming
    /// that a recovered or overlapping span must move forward.
    pub(crate) fn ordered_ranges(&self, encoding: Encoding) -> impl FnMut(TextRange) -> Range + '_ {
        let starts = &self.index.0;
        let mut line = 0;
        let mut position = move |offset: usize| {
            let offset = self.text.floor_char_boundary(offset);
            if starts.get(line + 1).is_some_and(|&next| next <= offset) {
                line += 1;
            }
            if starts[line] > offset || starts.get(line + 1).is_some_and(|&next| next <= offset) {
                line = starts.partition_point(|&start| start <= offset) - 1;
            }
            self.position_on_line(line, offset, encoding)
        };
        move |range| {
            Range::new(
                position(usize::from(range.start())),
                position(usize::from(range.end())),
            )
        }
    }

    pub(crate) fn position(&self, offset: usize, encoding: Encoding) -> Position {
        let offset = self.text.floor_char_boundary(offset);
        let starts = &self.index.0;
        let line = starts.partition_point(|&start| start <= offset) - 1;
        self.position_on_line(line, offset, encoding)
    }

    fn position_on_line(&self, line: usize, offset: usize, encoding: Encoding) -> Position {
        let starts = &self.index.0;
        let prefix = self.text[starts[line]..offset].trim_end_matches(['\r', '\n']);
        let column = match encoding {
            Encoding::Utf8 => prefix.len(),
            Encoding::Utf16 => self.utf16_column(starts[line], prefix),
        };
        Position::new(line as u32, column as u32)
    }

    // Tokens and highlights usually arrive in order. On a long line,
    // count only the characters since the previous boundary. For a jump
    // backwards, use whichever boundary is closer.
    fn utf16_column(&self, start: usize, prefix: &str) -> usize {
        let last = self.utf16.get();
        let bytes = prefix.len();
        let units = if last.start != start {
            prefix.encode_utf16().count()
        } else if bytes >= last.bytes {
            last.units + prefix[last.bytes..].encode_utf16().count()
        } else if last.bytes - bytes < bytes {
            last.units
                - self.text[start + bytes..start + last.bytes]
                    .encode_utf16()
                    .count()
        } else {
            prefix.encode_utf16().count()
        };
        self.utf16.set(Column {
            start,
            bytes,
            units,
        });
        units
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
    fn utf16_offsets_match_character_boundaries_before_and_after_non_ascii_text() {
        let text = "heading\r\nascii-prefixα📦x\n";
        let lines = Lines::new(text);
        let line = "ascii-prefixα📦x";
        let start = "heading\r\n".len();
        for column in 0..=line.encode_utf16().count() + 2 {
            let prefix: Vec<_> = line.encode_utf16().take(column).collect();
            let expected = String::from_utf16(&prefix).ok().map(|s| start + s.len());
            assert_eq!(
                lines.offset(Position::new(1, column as u32), Encoding::Utf16),
                expected,
            );
        }
    }

    #[test]
    fn utf16_columns_match_full_prefixes_in_any_order() {
        let mut text = Cow::Owned(format!("{}\r\nα📦x\n\rend", "aβ😀e\u{301}".repeat(80)));
        let mut index = LineIndex::new(&text);
        for replacement in ["", "🦀"] {
            index.replace(&mut text, 0..0, replacement);
            let lines = index.lines(&text);
            let offsets = 0..=text.len() + 1;
            for offset in offsets
                .clone()
                .chain(offsets.clone().rev())
                .chain(offsets.map(|i| (i * 137) % (text.len() + 1)))
            {
                let end = text.floor_char_boundary(offset);
                let row = index.0.partition_point(|&start| start <= end) - 1;
                let prefix = text[index.0[row]..end].trim_end_matches(['\r', '\n']);
                for (encoding, column) in [
                    (Encoding::Utf16, prefix.encode_utf16().count()),
                    (Encoding::Utf8, prefix.len()),
                ] {
                    assert_eq!(
                        lines.position(offset, encoding),
                        Position::new(row as u32, column as u32),
                    );
                }
            }
        }
    }

    #[test]
    fn selecting_sorted_offsets_by_line_preserves_each_hint_in_range() {
        let text = "a😀b\r\nβ\rx\n";
        let lines = Lines::new(text);
        // Include a duplicate of every hint, both sides of CRLF and EOF.
        let rows: Vec<_> = (0..=text.len())
            .filter(|&at| text.is_char_boundary(at))
            .flat_map(|at| [at, at])
            .collect();
        // Some endpoints lie within the surrogate pair, or past the file.
        let positions: Vec<_> = (0..=4)
            .flat_map(|line| (0..=7).map(move |column| Position::new(line, column)))
            .chain([Position::new(u32::MAX, u32::MAX)])
            .collect();
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            for &start in &positions {
                for &end in &positions {
                    let range = Range::new(start, end);
                    let on_lines = lines.on_lines(&rows, range, |&at| at);
                    let select = |rows: &[usize]| {
                        rows.iter()
                            .copied()
                            .filter(|&at| (start..=end).contains(&lines.position(at, encoding)))
                            .collect::<Vec<_>>()
                    };
                    assert_eq!(select(on_lines), select(&rows), "{range:?}");
                    assert!(on_lines.iter().all(|&at| {
                        (start.line..=end.line).contains(&lines.position(at, encoding).line)
                    }));
                }
            }
        }
    }

    #[test]
    fn ordered_ranges_agree_with_independent_positions_even_on_jumps() {
        let text = "a😀bc\r\n\nβ\rπ\n😀\nlast";
        let index = LineIndex::new(text);
        let offsets = 0..=text.len() + 1;
        for encoding in [Encoding::Utf8, Encoding::Utf16] {
            let lines = index.lines(text);
            let mut ordered = lines.ordered_ranges(encoding);
            let reference = index.lines(text);
            for start in offsets
                .clone()
                .chain(offsets.clone().rev())
                .chain(offsets.clone().map(|i| i * 17 % (text.len() + 2)))
            {
                for end in start..=text.len() + 1 {
                    let range = TextRange::new((start as u32).into(), (end as u32).into());
                    assert_eq!(
                        ordered(range),
                        reference.range(range, encoding),
                        "{range:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn rescanned_line_boundaries_match_a_fresh_index() {
        let original = "a\r\n😀\nb\rc\r\n\n";
        let boundaries = (0..=original.len()).filter(|&n| original.is_char_boundary(n));
        let index = LineIndex::new(original);
        for start in boundaries.clone() {
            for end in boundaries.clone().filter(|&end| end >= start) {
                for inserted in ["", "x", "😀", "\r", "\n", "\r\nz\n"] {
                    let mut text = Cow::Borrowed(original);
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
