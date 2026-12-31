//! File URIs and positions in editor buffers.
pub(crate) use langwright_editor::{Encoding, IndexedLines, LineIndex, Lines};
use lsp_types::Uri;
use std::path::{Path, PathBuf};
use url::Url;

pub(crate) fn file_path(uri: &Uri) -> Option<PathBuf> {
    Url::parse(uri.as_str()).ok()?.to_file_path().ok()
}

pub(crate) fn file_uri(path: &Path) -> Option<Uri> {
    Url::from_file_path(path).ok()?.as_str().parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gcsl2::diagnostics::TextRange;
    use lsp_types::{Position, Range};
    use std::borrow::Cow;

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
                let row = index.starts().partition_point(|&start| start <= end) - 1;
                let prefix = text[index.starts()[row]..end].trim_end_matches(['\r', '\n']);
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
                        changed.starts(),
                        LineIndex::new(&text).starts(),
                        "{start}..{end} {inserted:?}"
                    );
                }
            }
        }
        assert_eq!(index.starts(), LineIndex::new(original).starts());
    }
}
