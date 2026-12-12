//! Guessing what an unknown name was meant to be.

use gcsl2_syntax::literal::parse_number;

/// The most separators a name is split at and ways to show in a diagnostic.
const MAX_SEPARATORS: usize = 10;
const MAX_SUGGESTIONS: usize = 3;

#[derive(Default)]
pub(crate) struct Splits<'a> {
    pub suggestions: Vec<String>,
    /// The words of *all* valid splits, including ones not displayed, for
    /// suppressing unused-binding warnings. Repetitions do not matter.
    pub words: Vec<&'a str>,
}

/// The ways to read `name` as operands joined by `+` and `-`, such as `i+1`
/// as `i + 1`, in which every operand is a number or satisfies `is_known`.
pub(crate) fn splits(name: &str, is_known: impl Fn(&str) -> bool) -> Splits<'_> {
    // Where a `+` or `-` could be an operator: not first, since a name
    // cannot start with one.
    let mut separators = [0; MAX_SEPARATORS];
    let mut len = 0;
    for (at, c) in name.char_indices().skip(1) {
        if matches!(c, '+' | '-') {
            if len == MAX_SEPARATORS {
                return Splits::default();
            }
            separators[len] = at;
            len += 1;
        }
    }
    let separators = &separators[..len];

    let is_operand = |part: &str| !part.is_empty() && (is_known(part) || is_number(part));
    match separators {
        [] => return Splits::default(),
        &[at] => {
            let (left, right) = (&name[..at], &name[at + 1..]);
            return if is_operand(left) && is_operand(right) {
                Splits {
                    suggestions: vec![spaced(name, separators, 1)],
                    words: vec![left, &name[at..=at], right],
                }
            } else {
                Splits::default()
            };
        }
        _ => {}
    }

    let mut found = Splits::default();
    // Keep only valid prefixes. Each separator owns a range of choices
    // ending there, so every possible operand is checked at most once.
    // Grouping by the last (highest) bit keeps suggestions in mask order.
    let mut choices = Vec::new();
    let mut ranges = [const { 0..0 }; MAX_SEPARATORS];
    // Only the first three choices of a prefix can reach the first three
    // suggestions. Separately track which operators occur on *any* path
    // to it, so we can recover all the words without expanding every path.
    let mut operators = [0u16; MAX_SEPARATORS];
    let mut operands = Vec::new();
    let mut used = 0;
    for (bit, &at) in separators.iter().enumerate() {
        let mark = 1u16 << bit;
        operators[bit] = mark;
        let first = choices.len();
        if is_operand(&name[..at]) {
            choices.push(mark);
            operands.push((mark, &name[..at]));
        }
        for (previous, &start) in separators[..bit].iter().enumerate() {
            let range = ranges[previous].clone();
            if !range.is_empty() && is_operand(&name[start + 1..at]) {
                operands.push((mark, &name[start + 1..at]));
                operators[bit] |= operators[previous];
                for i in range.take(MAX_SUGGESTIONS - (choices.len() - first)) {
                    choices.push(choices[i] | mark);
                }
            }
        }
        ranges[bit] = first..choices.len();
        if first < choices.len() && is_operand(&name[at + 1..]) {
            used |= operators[bit];
            found.words.push(&name[at + 1..]);
            let left = MAX_SUGGESTIONS - found.suggestions.len();
            for &choice in choices[first..].iter().take(left) {
                found
                    .suggestions
                    .push(spaced(name, &separators[..=bit], choice));
            }
        }
    }
    // Any valid operand ending at a used operator can join the same suffix.
    for (mark, operand) in operands {
        if used & mark != 0 {
            found.words.push(operand);
        }
    }
    for (bit, &at) in separators.iter().enumerate() {
        if used & (1 << bit) != 0 {
            found.words.push(&name[at..=at]);
        }
    }
    found
}

fn is_number(part: &str) -> bool {
    part.starts_with(|c: char| c.is_ascii_digit()) && parse_number(part).is_ok()
}

fn spaced(name: &str, separators: &[usize], choice: u16) -> String {
    // A word that needs no quoting inside `total-if` may be a keyword
    // on its own. Keep numeric literals, including exponents, intact.
    fn operand(text: &mut String, part: &str) {
        if is_number(part) {
            text.push_str(part);
        } else {
            text.push_str(&gcsl2_syntax::name::display(part));
        }
    }
    let mut text = String::with_capacity(name.len() + 2 * choice.count_ones() as usize);
    let mut start = 0;
    for (bit, &at) in separators.iter().enumerate() {
        if choice & (1 << bit) != 0 {
            operand(&mut text, &name[start..at]);
            text.push(' ');
            text.push_str(&name[at..=at]);
            text.push(' ');
            start = at + 1;
        }
    }
    operand(&mut text, &name[start..]);
    text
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
        let mut name = self.name.as_slice();
        let m = candidate.chars().count();
        let difference = name.len().abs_diff(m);
        if difference > limit {
            return None;
        }
        if difference == limit {
            // All edits must be insertions or all deletions.
            let fits = if name.len() >= m {
                let mut longer = name.iter();
                candidate.chars().all(|c| longer.any(|&x| x == c))
            } else {
                let mut longer = candidate.chars();
                name.iter().all(|&c| longer.any(|x| x == c))
            };
            return fits.then_some(limit);
        }
        // Editing a common prefix cannot improve the distance, even with
        // adjacent swaps. Keep repeated package prefixes out of the table.
        let mut chars = candidate.chars().peekable();
        while let Some((first, rest)) = name.split_first()
            && chars.next_if_eq(first).is_some()
        {
            name = rest;
        }
        if name.is_empty() || chars.peek().is_none() {
            return Some(difference);
        }
        let n = name.len();
        let [mut before, mut previous, mut row] = self.rows.each_mut();
        // Size for the original name once, then use just the suffix width.
        for buffer in [&mut *before, &mut *previous, &mut *row] {
            buffer.resize(self.name.len() + 1, 0);
        }
        for (j, value) in previous[..=n].iter_mut().enumerate() {
            *value = j;
        }
        let mut last = None;
        for (at, c) in chars.enumerate() {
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
        let suggestions = |name| {
            splits(name, |part| {
                matches!(part, "i" | "total" | "count" | "total-count")
            })
            .suggestions
        };
        assert_eq!(suggestions("i+1"), ["i + 1"]);
        assert_eq!(
            suggestions("total-count-1"),
            ["total-count - 1", "total - count - 1"]
        );
        assert!(suggestions("x-1").is_empty());
        assert!(suggestions("i-x").is_empty());
        assert_eq!(suggestions("i+0x1f"), ["i + 0x1f"]);
        assert_eq!(suggestions("i+1e-3"), ["i + 1e-3"]);
        assert_eq!(
            splits("γ-1+2", |part| part == "γ").suggestions,
            ["`γ` - 1 + 2"]
        );
        assert!(suggestions("i-").is_empty());
        assert!(suggestions("i").is_empty());
    }

    #[test]
    fn splits_agree_with_trying_every_spacing_in_order() {
        fn known(part: &str) -> bool {
            matches!(part, "x" | "x-x" | "x+x" | "x-1" | "x+1-x")
        }
        fn check(name: &str) {
            let mut all = vec![name.to_owned()];
            // Adding spaces around the next operator sets a higher bit.
            // Duplicate the list so the previous choices stay in order.
            for (at, c) in name.char_indices().skip(1) {
                if matches!(c, '+' | '-') {
                    for i in 0..all.len() {
                        let mut text = all[i].clone();
                        let pos = at + text.len() - name.len();
                        text.insert(pos + 1, ' ');
                        text.insert(pos, ' ');
                        all.push(text);
                    }
                }
            }
            let expected: Vec<_> = all
                .into_iter()
                .skip(1)
                .filter(|text| {
                    text.split(' ').step_by(2).all(|part| {
                        known(part) || (part.starts_with('1') && parse_number(part).is_ok())
                    })
                })
                .collect();
            let found = splits(name, known);
            assert_eq!(
                found.suggestions,
                expected[..expected.len().min(3)],
                "{name:?}"
            );
            let words = expected.iter().flat_map(|text| text.split(' '));
            let expected_words = words.collect::<std::collections::BTreeSet<_>>();
            assert_eq!(
                found
                    .words
                    .into_iter()
                    .collect::<std::collections::BTreeSet<_>>(),
                expected_words,
                "{name:?}"
            );
            if name.len() < 6 {
                for c in ['x', '1', '-', '+'] {
                    check(&format!("{name}{c}"));
                }
            }
        }
        check("");
        check("x-x-x-x-x-x-x-x-x-x-x");
        check("x+1-x+x-x+1-x+x+1-x");
    }

    #[test]
    fn splits_bound_operand_lookups_even_when_every_spacing_is_valid() {
        let calls = std::cell::Cell::new(0);
        let known = |_: &str| {
            calls.set(calls.get() + 1);
            true
        };
        let name = "x-x-x-x-x-x-x-x-x-x-x";
        let found = splits(name, known);
        assert_eq!(found.suggestions.len(), 3);
        assert!(found.words.contains(&"x-x-x-x-x-x-x-x"));
        // Every contiguous range of operands except the name itself.
        assert!(calls.get() < 11 * 12 / 2);
        calls.set(0);
        assert!(splits(&format!("{name}-x"), known).suggestions.is_empty());
        assert_eq!(calls.get(), 0);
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
        names.extend([
            "lib-γ-system-base".to_owned(),
            "lib-γ-system-bsae".to_owned(),
            "lib-γ-system-bases".to_owned(),
            "lib-γ-system-".to_owned(),
            "lib-γ-sysetm-base".to_owned(),
            "lib-γ-system-bé".to_owned(),
        ]);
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
