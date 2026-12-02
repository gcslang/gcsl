//! Reading a syntax tree from its green nodes.
//!
//! A [`SyntaxNode`] is made for each node a walk visits, which costs an
//! allocation each. A walk that reads only a few kinds of node, such as
//! the names a definition's body reads, can read the green nodes under
//! one instead, which are already made, and make a [`SyntaxNode`] only of
//! the few it needs: see [`GreenRef`].

use rowan::{GreenNodeData, NodeOrToken};

use crate::{Lang, SyntaxKind, SyntaxNode};

/// A node of a syntax tree, as its green node: its kind and its children,
/// without where it is in its tree.
#[derive(Clone, Copy, Debug)]
pub struct GreenRef<'a>(&'a GreenNodeData);

impl<'a> GreenRef<'a> {
    /// The green node under `node`.
    pub fn of(node: &'a SyntaxNode) -> Self {
        match node.green() {
            std::borrow::Cow::Borrowed(green) => Self(green),
            std::borrow::Cow::Owned(_) => {
                unreachable!("a node of a tree borrows its green node from the tree")
            }
        }
    }

    /// Its kind.
    pub fn kind(self) -> SyntaxKind {
        <Lang as rowan::Language>::kind_from_raw(self.0.kind())
    }

    /// Its first token that is not trivia, among its own children, with
    /// its kind and its text: what an `ast` node's `token()` gives.
    pub fn first_token(self) -> Option<(SyntaxKind, &'a str)> {
        self.0.children().find_map(|child| match child {
            NodeOrToken::Token(token) => {
                let kind = <Lang as rowan::Language>::kind_from_raw(token.kind());
                (!kind.is_trivia()).then(|| (kind, token.text()))
            }
            NodeOrToken::Node(_) => None,
        })
    }

    /// It and every node under it, in the order
    /// [`SyntaxNode::descendants`] gives them: each before its children,
    /// which are in order.
    pub fn descendants(self) -> impl Iterator<Item = GreenRef<'a>> {
        let mut stack = vec![self];
        std::iter::from_fn(move || {
            let next = stack.pop()?;
            let at = stack.len();
            stack.extend(next.0.children().filter_map(|child| match child {
                NodeOrToken::Node(node) => Some(GreenRef(node)),
                NodeOrToken::Token(_) => None,
            }));
            stack[at..].reverse();
            Some(next)
        })
    }

    /// It, as a [`SyntaxNode`] that is the root of a tree of its own: its
    /// text ranges start at its own start.
    pub fn to_node(self) -> SyntaxNode {
        SyntaxNode::new_root(self.0.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::GreenRef;
    use crate::{SyntaxKind, parse};
    use gcsl2_diagnostics::FileId;

    #[test]
    fn descendants_are_in_the_order_of_syntax_nodes() {
        let parse = parse(
            FileId::from_index(0),
            "fn f(x: Int) { let y = [x, g(x).z]\nif y.len() > 1 { y } else { [] } }",
        );
        let root = parse.syntax();
        let nodes: Vec<SyntaxKind> = root.descendants().map(|node| node.kind()).collect();
        let green: Vec<SyntaxKind> = GreenRef::of(&root)
            .descendants()
            .map(GreenRef::kind)
            .collect();
        assert_eq!(green, nodes);
        let tokens: Vec<Option<(SyntaxKind, String)>> = root
            .descendants()
            .map(|node| {
                node.children_with_tokens()
                    .filter_map(rowan::NodeOrToken::into_token)
                    .find(|token| !token.kind().is_trivia())
                    .map(|token| (token.kind(), token.text().to_owned()))
            })
            .collect();
        let green: Vec<Option<(SyntaxKind, String)>> = GreenRef::of(&root)
            .descendants()
            .map(|node| {
                node.first_token()
                    .map(|(kind, text)| (kind, text.to_owned()))
            })
            .collect();
        assert_eq!(green, tokens);
    }
}
