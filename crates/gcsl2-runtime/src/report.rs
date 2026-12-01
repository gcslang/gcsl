//! Reports of conditions that do not hold, as `assert` makes them.
//!
//! A report says the condition as written, then the text and value of each
//! of its parts, one to a line, leaving out a part whose text is its value,
//! as a literal's is. When the condition compares two values for equality
//! and their debug forms are long, it also shows where they first differ,
//! so that the difference is easy to find.

/// How long a value's debug form must be for a report to show where two
/// values differ, rather than leaving the reader to compare them.
const LONG: usize = 40;

/// How many characters a difference shows on each side of where two
/// values first differ.
const CONTEXT: usize = 24;

/// The report of `condition`, whose parts are written `texts` and have the
/// debug forms `shown`, with `message` after it if one is written.
/// `compares` says whether the condition compares the first two parts for
/// equality.
pub(crate) fn report(
    condition: &str,
    texts: &[std::sync::Arc<str>],
    shown: &[String],
    compares: bool,
    message: Option<&str>,
) -> String {
    let mut out = format!("assertion failed: {condition}");
    if let Some(message) = message {
        out.push_str(&format!("\n  {message}"));
    }
    for (text, value) in texts.iter().zip(shown) {
        if **text == **value {
            continue;
        }
        out.push_str(&format!("\n  {text} is {value}"));
    }
    if compares
        && let [left, right, ..] = shown
        && (left.chars().count() > LONG || right.chars().count() > LONG)
        && let Some(difference) = difference(left, right)
    {
        out.push_str(&difference);
    }
    out
}

/// Where `left` and `right` first differ, as lines that show each around
/// that place, with a mark under it; `None` if they do not differ.
fn difference(left: &str, right: &str) -> Option<String> {
    let left: Vec<char> = left.chars().collect();
    let right: Vec<char> = right.chars().collect();
    let at = left
        .iter()
        .zip(&right)
        .position(|(a, b)| a != b)
        .unwrap_or(left.len().min(right.len()));
    if at == left.len() && at == right.len() {
        return None;
    }
    let start = at.saturating_sub(CONTEXT);
    let excerpt = |chars: &[char]| {
        let end = (at + CONTEXT).min(chars.len());
        let mut text = String::new();
        if start > 0 {
            text.push('…');
        }
        text.extend(&chars[start..end.max(start)]);
        if end < chars.len() {
            text.push('…');
        }
        text
    };
    let offset = usize::from(start > 0) + (at - start);
    Some(format!(
        "\n  they differ at character {}:\n    left:  {}\n    right: {}\n           {}^",
        at + 1,
        excerpt(&left),
        excerpt(&right),
        " ".repeat(offset)
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn leaves_out_parts_whose_text_is_their_value() {
        let texts: Vec<Arc<str>> = vec!["vm.cpus".into(), "4".into(), "vm".into()];
        let shown = vec!["2".to_owned(), "4".to_owned(), "{ cpus = 2 }".to_owned()];
        assert_eq!(
            report("vm.cpus == 4", &texts, &shown, true, Some("wrong CPUs")),
            "assertion failed: vm.cpus == 4\n  wrong CPUs\n  vm.cpus is 2\n  vm is { cpus = 2 }"
        );
    }

    #[test]
    fn shows_where_long_values_differ() {
        let texts: Vec<Arc<str>> = vec!["a".into(), "b".into()];
        let left = format!("\"{}x{}\"", "a".repeat(30), "c".repeat(30));
        let right = format!("\"{}y{}\"", "a".repeat(30), "c".repeat(30));
        let text = report("a == b", &texts, &[left, right], true, None);
        assert!(text.contains("they differ at character 32"), "{text}");
        assert!(
            text.ends_with(&format!("{}^", " ".repeat(11 + 25))),
            "{text}"
        );
    }
}
