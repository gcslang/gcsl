//! Guessing what an unknown name was meant to be.

use gcsl2_syntax::literal::parse_number;

/// The most separators a name is split at, beyond which splitting is not
/// tried: each one doubles the ways to split it.
const MAX_SEPARATORS: usize = 10;

/// The ways to read `name` as operands joined by `+` and `-`, such as `i+1`
/// as `i + 1`, in which every operand is a number or satisfies `is_known`.
/// Each way is the text with spaces around the operators.
pub(crate) fn splits(name: &str, is_known: impl Fn(&str) -> bool) -> Vec<String> {
    // Where a `+` or `-` could be an operator: not first, since a name
    // cannot start with one.
    let separators: Vec<usize> = name
        .char_indices()
        .skip(1)
        .filter(|(_, c)| matches!(c, '+' | '-'))
        .map(|(index, _)| index)
        .collect();
    if separators.is_empty() || separators.len() > MAX_SEPARATORS {
        return Vec::new();
    }

    let is_number =
        |part: &str| part.starts_with(|c: char| c.is_ascii_digit()) && parse_number(part).is_ok();
    let is_operand = |part: &str| !part.is_empty() && (is_known(part) || is_number(part));
    let mut found = Vec::new();
    // Each choice of separators to treat as operators; zero is the name
    // itself, which is unknown.
    for choice in 1u32..(1 << separators.len()) {
        let mut text = String::new();
        let mut start = 0;
        let mut ok = true;
        for (bit, &at) in separators.iter().enumerate() {
            if choice & (1 << bit) == 0 {
                continue;
            }
            let part = &name[start..at];
            ok &= is_operand(part);
            text.push_str(part);
            text.push(' ');
            text.push_str(&name[at..=at]);
            text.push(' ');
            start = at + 1;
        }
        let last = &name[start..];
        ok &= is_operand(last);
        text.push_str(last);
        if ok {
            found.push(text);
        }
    }
    found
}

/// The candidate closest to `name` in spelling, if any is close enough to
/// be a likely typo: about one edit in three, and never every character.
pub(crate) fn similar<'c>(
    name: &str,
    candidates: impl IntoIterator<Item = &'c str>,
) -> Option<&'c str> {
    let length = name.chars().count();
    candidates
        .into_iter()
        .filter(|candidate| *candidate != name)
        .map(|candidate| (distance(name, candidate), candidate))
        .filter(|(distance, _)| close(*distance, length))
        .min_by_key(|(distance, candidate)| (*distance, *candidate))
        .map(|(_, candidate)| candidate)
}

/// Whether [`similar`] can offer `candidate` for `name`, or `candidate` is
/// `name`: see [`crate::may_suggest`].
pub(crate) fn near(name: &str, candidate: &str) -> bool {
    candidate == name || close(distance(name, candidate), name.chars().count())
}

/// Whether a candidate `distance` edits from a name `length` characters
/// long is close enough to offer: about one edit in three, and never every
/// character.
fn close(distance: usize, length: usize) -> bool {
    distance <= (length / 3).max(1) && distance < length
}

/// The edit distance between `a` and `b`: how many characters must be
/// inserted, removed, replaced or swapped with their neighbor to turn one
/// into the other.
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // Three rows of the usual table: two back, one back, and this one.
    let mut before: Vec<usize> = Vec::new();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            row[j] = (previous[j] + 1)
                .min(row[j - 1] + 1)
                .min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(before[j - 2] + 1);
            }
        }
        before = std::mem::replace(&mut previous, row);
    }
    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_into_known_names_and_numbers() {
        let known = |name: &str| matches!(name, "i" | "total" | "count" | "total-count");
        assert_eq!(splits("i+1", known), ["i + 1"]);
        assert_eq!(
            splits("total-count-1", known),
            ["total-count - 1", "total - count - 1"]
        );
        assert_eq!(splits("x-1", known), Vec::<String>::new());
        assert_eq!(splits("i-x", known), Vec::<String>::new());
        assert_eq!(splits("i+0x1f", known), ["i + 0x1f"]);
        assert_eq!(splits("i-", known), Vec::<String>::new());
        assert_eq!(splits("i", known), Vec::<String>::new());
    }

    #[test]
    fn distances() {
        assert_eq!(distance("count", "count"), 0);
        assert_eq!(distance("cuont", "count"), 1);
        assert_eq!(distance("cont", "count"), 1);
        assert_eq!(distance("kitten", "sitting"), 3);
    }

    #[test]
    fn similar_names() {
        let names = ["count", "total", "width"];
        assert_eq!(similar("cuont", names), Some("count"));
        assert_eq!(similar("widht", names), Some("width"));
        assert_eq!(similar("x", names), None);
        assert_eq!(similar("height", names), None);
        assert_eq!(similar("c", ["b"]), None);
        assert_eq!(similar("ab", ["ac"]), Some("ac"));
    }
}
