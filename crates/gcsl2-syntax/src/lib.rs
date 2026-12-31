//! GCSL 2's lexer, parser and syntax tree.
//!
//! [`parse`] turns source text into a lossless syntax tree: every byte of
//! the input, whitespace included, is in the tree, so the text can be
//! recovered exactly and tools such as a formatter can work from it. Parsing
//! never fails. Errors are reported as diagnostics, and the tree still holds
//! everything, with text the parser could not make sense of in
//! [`SyntaxKind::Error`] nodes.
//!
//! The tree is built with [rowan]. Its underlying green tree is immutable
//! and can be shared between threads; [`Parse::syntax`] gives a view of it
//! for walking.

pub mod ast;
pub mod green;
mod kind;
pub mod lexer;
pub mod literal;
pub mod name;
mod parser;
pub mod prepared;
pub mod string;

use gcsl2_diagnostics::{Diagnostic, FileId};
use rowan::GreenNode;

pub use kind::{Lang, SyntaxElement, SyntaxKind, SyntaxNode, SyntaxNodePtr, SyntaxToken};
pub use parser::{MAX_NESTING, PARSE_STACK};

/// The result of parsing: a syntax tree and the problems found building it.
#[derive(Clone, Debug)]
pub struct Parse {
    green: GreenNode,
    diagnostics: Vec<Diagnostic>,
    too_deep: bool,
    has_properties: bool,
    /// The number of import nodes, or an upper bound for a prepared tree.
    import_limit: u32,
}

/// Immutable editor input. All sessions using this handle share one parse.
#[derive(Clone)]
pub struct SharedParse(std::sync::Arc<langwright_syntax::Resident<Parse>>);

impl SharedParse {
    /// Prepare an unparsed buffer.
    pub fn new(text: std::sync::Arc<str>) -> Self {
        Self(std::sync::Arc::new(langwright_syntax::Resident::new(
            text,
            |text| parse(FileId::from_index(0), text),
        )))
    }

    /// Original buffer.
    pub fn text(&self) -> &std::sync::Arc<str> {
        self.0.text()
    }

    /// Syntax-only view, with file number zero.
    pub fn get(&self) -> &Parse {
        self.0.get()
    }

    /// Share the immutable tree and bind every diagnostic location to the session file.
    pub fn in_file(&self, file: FileId) -> Parse {
        let mut result = self.get().clone();
        if file.index() != 0 {
            result.diagnostics = result
                .diagnostics
                .into_iter()
                .map(|d| {
                    d.try_map(|mut span| {
                        span.file = file;
                        Ok::<_, std::convert::Infallible>(span)
                    })
                    .unwrap()
                })
                .collect();
        }
        result
    }
}

impl Parse {
    /// The tree's root node.
    pub fn syntax(&self) -> SyntaxNode {
        SyntaxNode::new_root(self.green.clone())
    }

    /// The tree's root, typed.
    ///
    /// # Panics
    ///
    /// Never: the parser always builds a root.
    pub fn root(&self) -> ast::Root {
        ast::Root::cast(self.syntax()).expect("the parser builds a root")
    }

    /// The problems found while parsing.
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }

    /// Whether the input nested more deeply than [`MAX_NESTING`] allows,
    /// which was reported, and the rest of it was taken as an error.
    pub fn nested_too_deeply(&self) -> bool {
        self.too_deep
    }

    /// Whether the parser found a property declaration or a `#[…]`
    /// annotation, including inside a block.
    pub fn has_properties(&self) -> bool {
        self.has_properties
    }

    /// Imports and re-exports, including those in nested blocks, in
    /// source order. A freshly parsed file needs no scan past its last import.
    pub fn imports(&self) -> impl Iterator<Item = ast::Import> {
        self.syntax()
            .descendants()
            .filter_map(ast::Import::cast)
            .take(self.import_limit as usize)
    }

    /// The immutable tree, which can be shared between threads.
    pub fn green(&self) -> &GreenNode {
        &self.green
    }
}

/// Parses `text`, the contents of `file`, as a file: a sequence of
/// statements.
pub fn parse(file: FileId, text: &str) -> Parse {
    let tokens = lexer::lex(text);
    parser::parse(file, text, &tokens)
}
