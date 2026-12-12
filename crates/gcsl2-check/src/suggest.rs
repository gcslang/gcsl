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
    let mut spelling = Spelling::new(name);
    let length = spelling.name.len();
    if length < 2 {
        return None;
    }
    let mut limit = (length / 3).max(1);
    let mut best = None;
    for candidate in candidates {
        if candidate != name
            && let Some(distance) = spelling.distance(candidate, limit)
            && best.is_none_or(|before| (distance, candidate) < before)
        {
            best = Some((distance, candidate));
            // Another spelling may tie and come first alphabetically.
            limit = distance;
        }
    }
    best.map(|(_, candidate)| candidate)
}

/// Whether [`similar`] can offer `candidate` for `name`, or `candidate` is
/// `name`: see [`crate::may_suggest`].
pub(crate) fn near(name: &str, candidate: &str) -> bool {
    candidate == name || similar(name, [candidate]).is_some()
}

/// The same name and three rows of edit distances for every candidate.
/// Work in characters, including for names outside ASCII.
struct Spelling {
    name: Vec<char>,
    rows: [Vec<usize>; 3],
}

impl Spelling {
    fn new(name: &str) -> Self {
        Self {
            name: name.chars().collect(),
            rows: Default::default(),
        }
    }

    /// Insertions, deletions, substitutions and swaps of adjacent
    /// characters. None if the distance exceeds `limit`.
    fn distance(&mut self, candidate: &str, limit: usize) -> Option<usize> {
        let name = &self.name;
        let n = name.len();
        let m = candidate.chars().count();
        if n.abs_diff(m) > limit {
            return None;
        }
        if n.abs_diff(m) == limit {
            // All edits must be insertions or all deletions.
            let fits = if n >= m {
                let mut longer = name.iter();
                candidate.chars().all(|c| longer.any(|&x| x == c))
            } else {
                let mut longer = candidate.chars();
                name.iter().all(|&c| longer.any(|x| x == c))
            };
            return fits.then_some(limit);
        }
        if n == 0 || m == 0 {
            return Some(n.max(m));
        }
        let [mut before, mut previous, mut row] = self.rows.each_mut();
        for buffer in [&mut *before, &mut *previous, &mut *row] {
            buffer.resize(n + 1, 0);
        }
        for (j, value) in previous.iter_mut().enumerate() {
            *value = j;
        }
        let mut last = None;
        for (at, c) in candidate.chars().enumerate() {
            let i = at + 1;
            // Outside this band the difference in prefix lengths alone
            // costs too much. Set the two edges before reusing a row.
            let start = i.saturating_sub(limit).max(1);
            let end = (i + limit).min(n);
            row[start - 1] = if start == 1 { i } else { limit + 1 };
            if end < n {
                row[end + 1] = limit + 1;
            }
            let mut least = limit + 1;
            for j in start..=end {
                let cost = usize::from(c != name[j - 1]);
                let mut edits = (previous[j] + 1)
                    .min(row[j - 1] + 1)
                    .min(previous[j - 1] + cost);
                if j > 1 && c == name[j - 2] && last == Some(name[j - 1]) {
                    edits = edits.min(before[j - 2] + 1);
                }
                row[j] = edits;
                least = least.min(edits);
            }
            if least > limit {
                return None;
            }
            (before, previous, row) = (previous, row, before);
            last = Some(c);
        }
        (previous[n] <= limit).then_some(previous[n])
    }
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
    fn bounded_distances_agree_with_the_full_table() {
        fn full(a: &str, b: &str) -> usize {
            let a: Vec<_> = a.chars().collect();
            let b: Vec<_> = b.chars().collect();
            let mut cost = vec![vec![0; b.len() + 1]; a.len() + 1];
            for i in 0..=a.len() {
                for j in 0..=b.len() {
                    cost[i][j] = if i == 0 || j == 0 {
                        i + j
                    } else {
                        let mut d = (cost[i - 1][j] + 1)
                            .min(cost[i][j - 1] + 1)
                            .min(cost[i - 1][j - 1] + usize::from(a[i - 1] != b[j - 1]));
                        if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                            d = d.min(cost[i - 2][j - 2] + 1);
                        }
                        d
                    };
                }
            }
            cost[a.len()][b.len()]
        }
        let mut names = vec![String::new()];
        for len in 0..4 {
            for i in 0..names.len() {
                if names[i].chars().count() == len {
                    for c in ['a', 'b', 'γ'] {
                        names.push(format!("{}{c}", names[i]));
                    }
                }
            }
        }
        for a in &names {
            let mut spelling = Spelling::new(a);
            for b in &names {
                let distance = full(a, b);
                for limit in 0..=4 {
                    assert_eq!(
                        spelling.distance(b, limit),
                        (distance <= limit).then_some(distance),
                        "{a:?}, {b:?}, {limit}"
                    );
                }
            }
        }
        assert_eq!(Spelling::new("kitten").distance("sitting", 3), Some(3));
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
        assert_eq!(similar("ac", ["bc", "aa", "ac"]), Some("aa"));
        assert_eq!(similar("füß", ["fßü", "fσß"]), Some("fßü"));
    }
}
