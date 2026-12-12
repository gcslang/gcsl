//! Syntax trees prepared ahead of time, to be built again without parsing:
//! for text known when a program is built, as the language's prelude is.
//!
//! [`prepare`] writes the tree parsed from some text as bytes, and
//! [`rebuild`] builds the same tree from those bytes and the same text. The
//! bytes hold each distinct token once, as its kind and a range of the
//! text, then each distinct node once, as its kind and its children, each
//! node after its children and the root last. Rebuilding makes each token
//! and node once and shares it wherever it recurs, as a green tree can: no
//! lexing, no parsing, and no hashing to find what recurs. The prelude has
//! about 12,600 nodes and tokens but fewer than 2,500 distinct ones.
//!
//! The bytes are little-endian 32-bit words: the text's length, the number
//! of tokens and of nodes; each token's kind, start and end; each node's
//! kind, its number of children and its children, each the index of a
//! token, or of a node with the lowest bit set, shifted left by one.

use std::collections::HashMap;

use rowan::{GreenNode, GreenToken, NodeOrToken, WalkEvent};

use crate::{Parse, SyntaxKind};

/// The tree of `parse`, parsed from `text`, prepared to be rebuilt by
/// [`rebuild`]; `None` if parsing it found a problem, since a prepared
/// tree has no diagnostics.
///
/// # Panics
///
/// If `parse` was not parsed from `text`.
pub fn prepare(text: &str, parse: &Parse) -> Option<Vec<u8>> {
    if !parse.diagnostics().is_empty() || parse.nested_too_deeply() {
        return None;
    }
    let root = parse.syntax();
    assert_eq!(
        root.text().len(),
        rowan::TextSize::of(text),
        "the tree was parsed from the text"
    );
    let mut tokens: Vec<[u32; 3]> = Vec::new();
    let mut token_ids: HashMap<(SyntaxKind, &str), u32> = HashMap::new();
    let mut nodes: Vec<(SyntaxKind, Vec<u32>)> = Vec::new();
    let mut node_ids: HashMap<(SyntaxKind, Vec<u32>), u32> = HashMap::new();
    // The children found so far of each node entered and not yet left.
    let mut open: Vec<Vec<u32>> = vec![Vec::new()];
    for event in root.preorder_with_tokens() {
        match event {
            WalkEvent::Enter(NodeOrToken::Node(_)) => open.push(Vec::new()),
            WalkEvent::Enter(NodeOrToken::Token(token)) => {
                let range = token.text_range();
                let text = &text[range];
                assert_eq!(text, token.text(), "the tree was parsed from the text");
                let id = *token_ids.entry((token.kind(), text)).or_insert_with(|| {
                    tokens.push([
                        u32::from(token.kind() as u16),
                        range.start().into(),
                        range.end().into(),
                    ]);
                    index(tokens.len() - 1)
                });
                open.last_mut()
                    .expect("a token is inside a node")
                    .push(id << 1);
            }
            WalkEvent::Leave(NodeOrToken::Node(node)) => {
                let children = open.pop().expect("a node left was entered");
                let key = (node.kind(), children);
                let id = match node_ids.get(&key) {
                    Some(id) => *id,
                    None => {
                        nodes.push(key.clone());
                        let id = index(nodes.len() - 1);
                        node_ids.insert(key, id);
                        id
                    }
                };
                open.last_mut()
                    .expect("the root's parent is the outermost list")
                    .push(id << 1 | 1);
            }
            WalkEvent::Leave(NodeOrToken::Token(_)) => {}
        }
    }
    // The root is the last node made, since it is left last and nothing
    // else is the same as it.
    debug_assert_eq!(open.pop(), Some(vec![index(nodes.len() - 1) << 1 | 1]));
    let mut words = vec![
        u32::from(rowan::TextSize::of(text)),
        index(tokens.len()),
        index(nodes.len()),
    ];
    words.extend(tokens.iter().flatten());
    for (kind, children) in &nodes {
        words.push(u32::from(*kind as u16));
        words.push(index(children.len()));
        words.extend(children);
    }
    Some(words.iter().flat_map(|word| word.to_le_bytes()).collect())
}

/// The tree [`prepare`] prepared as `prepared`, from `text`, built again,
/// as a parse that found no problem.
///
/// # Panics
///
/// If `prepared` was not prepared from a text of the length of `text`, or
/// is not what [`prepare`] writes.
pub fn rebuild(text: &str, prepared: &[u8]) -> Parse {
    let mut words = prepared
        .chunks_exact(4)
        .map(|word| u32::from_le_bytes(word.try_into().expect("a word is four bytes")));
    let mut next = || words.next().expect("a prepared tree is whole") as usize;
    assert_eq!(
        next(),
        text.len(),
        "a prepared tree is rebuilt from its own text"
    );
    let (token_count, node_count) = (next(), next());
    let tokens: Vec<GreenToken> = (0..token_count)
        .map(|_| {
            let kind = kind(next());
            let (start, end) = (next(), next());
            GreenToken::new(kind, &text[start..end])
        })
        .collect();
    let mut nodes: Vec<GreenNode> = Vec::with_capacity(node_count);
    let mut has_properties = false;
    let mut has_imports = false;
    for _ in 0..node_count {
        let kind = kind(next());
        has_imports |= kind.0 == SyntaxKind::Import as u16;
        has_properties |=
            kind.0 == SyntaxKind::PropertyDecl as u16 || kind.0 == SyntaxKind::PropertyUse as u16;
        let count = next();
        let node = GreenNode::new(
            kind,
            (0..count).map(|_| {
                let child = next();
                if child & 1 == 1 {
                    NodeOrToken::Node(nodes[child >> 1].clone())
                } else {
                    NodeOrToken::Token(tokens[child >> 1].clone())
                }
            }),
        );
        nodes.push(node);
    }
    Parse {
        green: nodes.pop().expect("a prepared tree has a root"),
        diagnostics: Vec::new(),
        too_deep: false,
        has_properties,
        // A node may occur repeatedly in the tree, so counting distinct
        // nodes would miss later copies of the same import.
        import_limit: if has_imports { u32::MAX } else { 0 },
    }
}

fn index(count: usize) -> u32 {
    u32::try_from(count).expect("fewer than 2 ** 31 tokens and nodes")
}

fn kind(word: usize) -> rowan::SyntaxKind {
    rowan::SyntaxKind(u16::try_from(word).expect("a kind is 16 bits"))
}

#[cfg(test)]
mod tests {
    use gcsl2_diagnostics::FileId;

    use super::{prepare, rebuild};
    use crate::parse;

    #[test]
    fn a_prepared_tree_is_rebuilt_as_it_was_parsed() {
        for text in [
            "",
            "1",
            "property retries(count: Int = 3)",
            "import lib\nimport lib\nexport item from api\nfn f() { import utils; 1 }",
            "fn f() { #[slow] let value = 1; value }",
            "x = 1\ny = x + 1 # a comment\n",
            "fn f(x: Int): String { \"{x} and {\"inner {x + 1}\"}\" }\nf(1)\nf(1)",
            "type T = { a: Int; b: List<String> }\nimpl T { fn len(): Int { this.a } }",
            "r\"\"\"raw {not} \"quoted\" \"\"\"",
        ] {
            let parsed = parse(FileId::from_index(0), text);
            assert!(parsed.diagnostics().is_empty(), "{text}");
            let prepared = prepare(text, &parsed).expect("parsed cleanly");
            let rebuilt = rebuild(text, &prepared);
            assert_eq!(rebuilt.green(), parsed.green(), "{text}");
            assert_eq!(rebuilt.has_properties(), parsed.has_properties(), "{text}");
            let ranges = |parse: &crate::Parse| {
                parse
                    .imports()
                    .map(|import| import.syntax().text_range())
                    .collect::<Vec<_>>()
            };
            assert_eq!(ranges(&rebuilt), ranges(&parsed), "{text}");
            assert_eq!(rebuilt.syntax().to_string(), text);
            assert!(rebuilt.diagnostics().is_empty());
            assert!(!rebuilt.nested_too_deeply());
        }
    }

    #[test]
    fn a_tree_with_problems_is_not_prepared() {
        let text = "x = (1";
        let parsed = parse(FileId::from_index(0), text);
        assert!(!parsed.diagnostics().is_empty());
        assert_eq!(prepare(text, &parsed), None);
    }

    #[test]
    #[should_panic(expected = "rebuilt from its own text")]
    fn a_prepared_tree_is_rebuilt_only_from_its_own_text() {
        let parsed = parse(FileId::from_index(0), "x = 1");
        let prepared = prepare("x = 1", &parsed).expect("parsed cleanly");
        rebuild("x = 12", &prepared);
    }
}
