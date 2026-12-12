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
    /// A view over borrowed green data, including the temporary copy
    /// returned for a mutable syntax tree.
    pub(crate) fn borrowed(green: &'a GreenNodeData) -> Self {
        Self(green)
    }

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

    /// Direct child nodes in source order, with the field position
    /// distinguished as in [`crate::ast::is_field_name`]. Two equal
    /// tokens in `name.name` can share a green node, so use the dot's
    /// position among the siblings to tell them apart.
    pub fn children_with_field_names(self) -> impl Iterator<Item = (Self, bool)> {
        let field = self.kind() == SyntaxKind::FieldExpr;
        let mut after_dot = false;
        self.0.children().filter_map(move |child| match child {
            NodeOrToken::Token(token) => {
                if field
                    && matches!(
                        <Lang as rowan::Language>::kind_from_raw(token.kind()),
                        SyntaxKind::Dot | SyntaxKind::QuestionDot
                    )
                {
                    after_dot = true;
                }
                None
            }
            NodeOrToken::Node(node) => {
                let node = Self(node);
                Some((node, after_dot && node.kind() == SyntaxKind::NameRef))
            }
        })
    }

    /// The first direct name reference on an assignment, as
    /// [`crate::ast::Assignment::target`] reads it.
    pub fn assignment_target(self) -> Option<&'a str> {
        if self.kind() != SyntaxKind::Assignment {
            return None;
        }
        self.children_with_field_names()
            .find(|(child, _)| child.kind() == SyntaxKind::NameRef)?
            .0
            .name()
    }

    /// The name held by a `Name` or `NameRef` node, without backticks.
    pub fn name(self) -> Option<&'a str> {
        let (kind, text) = self.first_token()?;
        if !kind.is_name() {
            return None;
        }
        crate::name::text(kind, text).ok()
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
    fn field_positions_agree_with_syntax_even_after_recovery() {
        for text in [
            "print.print; print?.print; a.b.c; x.$key; a.`quoted name`",
            "fn a.b(x) { x.foo() }\nlet a = object.\na?.; a..x",
            "let x = bad?.\nother.`unclosed",
        ] {
            let parsed = parse(FileId::from_index(0), text);
            let root = parsed.syntax();
            for parent in root.descendants() {
                let syntax: Vec<_> = parent
                    .children()
                    .map(|child| {
                        (
                            child.kind(),
                            child.kind() == SyntaxKind::NameRef
                                && crate::ast::is_field_name(&child),
                        )
                    })
                    .collect();
                let green: Vec<_> = GreenRef::of(&parent)
                    .children_with_field_names()
                    .map(|(child, field)| (child.kind(), field))
                    .collect();
                assert_eq!(syntax, green, "{parent}");
            }
        }
    }

    #[test]
    fn name_text_and_errors_agree_with_cursors_on_mutable_trees_too() {
        use crate::ast::{Expr, Name, Stmt};
        let parsed = parse(
            FileId::from_index(0),
            "let `type` = 1\nprint(`type`)\n( + )",
        );
        let tree = parsed.syntax();
        for root in [tree.clone(), tree.clone_for_update()] {
            let mut found = Vec::new();
            for node in root.descendants() {
                if let Some(name) = Name::cast(node.clone()) {
                    found.push(name.text().unwrap());
                }
                if let Some(Expr::Name(name)) = Expr::cast(node.clone()) {
                    found.push(name.text().unwrap());
                }
                if let Some(Stmt::Expr(expr)) = Stmt::cast(node.clone()) {
                    assert_eq!(
                        expr.has_error(),
                        node.descendants().any(|n| n.kind() == SyntaxKind::Error)
                    );
                }
            }
            assert_eq!(found, ["type", "print", "type"]);
        }
    }

    #[test]
    fn assignment_targets_match_typed_syntax_including_recovery() {
        use crate::ast::Stmt;
        for text in [
            "x := y; x += x; `a.b` *= other.value",
            "fn f() { while true { x += g(x) } }",
            "x := ; y += \n`a b` := (\nfield.",
        ] {
            let parsed = parse(FileId::from_index(0), text);
            let root = parsed.syntax();
            for node in root.descendants() {
                let target = match Stmt::cast(node.clone()) {
                    Some(Stmt::Assignment(assignment)) => {
                        assignment.target().and_then(|name| name.text())
                    }
                    _ => None,
                };
                assert_eq!(
                    GreenRef::of(&node).assignment_target(),
                    target.as_deref(),
                    "{node}"
                );
            }
        }
    }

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
