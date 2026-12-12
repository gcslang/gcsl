//! Editor features that only need the current file's syntax.

use std::collections::BTreeMap;

use gcsl2::diagnostics::TextRange;
use gcsl2_syntax::ast::{Name, Stmt};
use gcsl2_syntax::{SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken};
use lsp_types::{
    DocumentSymbol, DocumentSymbolResponse, FoldingRange, FoldingRangeClientCapabilities, Location,
    Position, SelectionRange, SymbolInformation, SymbolKind, Uri,
};

use crate::analysis::Document;
use crate::source::{Encoding, Lines};

// Keep recursive responses within clients' JSON nesting limits. A symbol
// and its array of children take two levels, plus the response envelope
// and the position objects inside the deepest range.
const MAX_HIERARCHY_DEPTH: usize = 48;

pub(crate) fn symbols(
    document: &Document,
    encoding: Encoding,
    hierarchical: bool,
) -> DocumentSymbolResponse {
    let tree = document.syntax();
    let lines = document.lines();
    if hierarchical {
        return DocumentSymbolResponse::Nested(outline(&tree, &lines, encoding));
    }

    DocumentSymbolResponse::Flat(flat_symbols(&tree, &lines, &document.uri, encoding, false))
}

pub(crate) fn workspace_symbols(
    tree: &SyntaxNode,
    text: &str,
    uri: &Uri,
    encoding: Encoding,
) -> Vec<SymbolInformation> {
    flat_symbols(tree, &Lines::new(text), uri, encoding, true)
}

#[allow(deprecated)] // The symbol type still requires initialization of this field.
fn flat_symbols(
    tree: &SyntaxNode,
    lines: &Lines<'_>,
    uri: &Uri,
    encoding: Encoding,
    workspace: bool,
) -> Vec<SymbolInformation> {
    enum Parent {
        Listed(usize),
        Local(SyntaxNode),
    }

    let mut flat: Vec<SymbolInformation> = Vec::new();
    let mut parents: Vec<(TextRange, Parent)> = Vec::new();
    for node in tree.descendants() {
        let range = node.text_range();
        while parents
            .last()
            .is_some_and(|(parent, _)| !parent.contains_range(range))
        {
            parents.pop();
        }
        // File outlines include local bindings. Workspace search skips
        // them, but a nested declaration may still need a local's name
        // as its container. Read it only when that happens.
        if workspace && node.kind() == K::Binding && !parents.is_empty() {
            parents.push((range, Parent::Local(node)));
            continue;
        }
        let Some((name, kind, selection)) = declaration(&node) else {
            continue;
        };
        let container_name = parents.iter().rev().find_map(|(_, parent)| match parent {
            Parent::Listed(i) => Some(flat[*i].name.clone()),
            Parent::Local(node) => declaration(node).map(|(name, _, _)| name),
        });
        parents.push((range, Parent::Listed(flat.len())));
        flat.push(SymbolInformation {
            name,
            kind,
            tags: None,
            deprecated: None,
            location: Location::new(uri.clone(), lines.range(selection, encoding)),
            container_name,
        });
    }
    flat
}

#[allow(deprecated)]
fn outline(tree: &SyntaxNode, lines: &Lines<'_>, encoding: Encoding) -> Vec<DocumentSymbol> {
    let mut roots = Vec::new();
    let mut parents: Vec<(TextRange, DocumentSymbol)> = Vec::new();
    for node in tree.descendants() {
        let range = node.text_range();
        while parents
            .last()
            .is_some_and(|(parent, _)| !parent.contains_range(range))
        {
            finish_symbol(&mut parents, &mut roots);
        }
        let Some((name, kind, selection)) = declaration(&node) else {
            continue;
        };
        if parents.len() == MAX_HIERARCHY_DEPTH {
            // A deeper declaration becomes a sibling of the last item.
            // Keep every symbol, its source location and traversal order.
            finish_symbol(&mut parents, &mut roots);
        }
        parents.push((
            range,
            DocumentSymbol {
                name,
                detail: None,
                kind,
                tags: None,
                deprecated: None,
                range: lines.range(range, encoding),
                selection_range: lines.range(selection, encoding),
                children: None,
            },
        ));
    }
    while !parents.is_empty() {
        finish_symbol(&mut parents, &mut roots);
    }
    roots
}

fn finish_symbol(parents: &mut Vec<(TextRange, DocumentSymbol)>, roots: &mut Vec<DocumentSymbol>) {
    let (_, symbol) = parents.pop().expect("a declaration is open");
    if let Some((_, parent)) = parents.last_mut() {
        parent.children.get_or_insert_with(Vec::new).push(symbol);
    } else {
        roots.push(symbol);
    }
}

fn declaration(node: &SyntaxNode) -> Option<(String, SymbolKind, TextRange)> {
    match Stmt::cast(node.clone())? {
        Stmt::FnDef(function) => {
            let kind = if node
                .parent()
                .is_some_and(|parent| parent.kind() == K::MemberList)
            {
                SymbolKind::METHOD
            } else {
                SymbolKind::FUNCTION
            };
            named(
                function.prefix().map(|prefix| prefix.names()),
                vec![function.name()?],
                kind,
            )
        }
        Stmt::Binding(binding) => {
            if let Some(name) = binding.name() {
                return named(
                    binding.prefix().map(|prefix| prefix.names()),
                    vec![name],
                    SymbolKind::VARIABLE,
                );
            }
            let pattern = binding.pattern()?;
            let syntax = pattern.syntax();
            Some((
                syntax.text().to_string(),
                SymbolKind::VARIABLE,
                syntax.text_range(),
            ))
        }
        Stmt::TypeDecl(ty) => {
            let names = ty.names();
            let kind = if names.len() > 1 {
                SymbolKind::ENUM_MEMBER
            } else if ty.trait_members().is_some() {
                SymbolKind::INTERFACE
            } else if ty.word("enum").is_some() {
                SymbolKind::ENUM
            } else {
                SymbolKind::CLASS
            };
            named(ty.prefix().map(|prefix| prefix.names()), names, kind)
        }
        Stmt::Impl(block) => {
            let target = block.self_ty()?;
            let selection = target.syntax().text_range();
            let target = target.syntax().text();
            let keyword = if block.default_token().is_some() {
                "default impl"
            } else {
                "impl"
            };
            let name = match block.trait_ty() {
                Some(ty) => format!("{keyword} {} for {target}", ty.syntax().text()),
                None => format!("{keyword} {target}"),
            };
            Some((name, SymbolKind::OBJECT, selection))
        }
        Stmt::KindDef(kind) => named(None, vec![kind.name()?], SymbolKind::FUNCTION),
        Stmt::KindedDef(function) => named(
            function.prefix().map(|prefix| prefix.names()),
            vec![function.name()?],
            SymbolKind::FUNCTION,
        ),
        Stmt::Property(property) => named(None, vec![property.name()?], SymbolKind::PROPERTY),
        _ => None,
    }
}

fn named(
    prefix: Option<Vec<Name>>,
    names: Vec<Name>,
    kind: SymbolKind,
) -> Option<(String, SymbolKind, TextRange)> {
    if prefix.is_none()
        && let [name] = names.as_slice()
    {
        return Some((name.text()?, kind, name.token().text_range()));
    }
    let start = prefix
        .as_ref()
        .and_then(|names| names.first())
        .or_else(|| names.first())?;
    let range = start
        .token()
        .text_range()
        .cover(names.last()?.token().text_range());
    let stem = names
        .iter()
        .map(Name::text)
        .collect::<Option<Vec<_>>>()?
        .join("::");
    let name = if let Some(prefix) = prefix {
        let prefix = prefix
            .iter()
            .map(Name::text)
            .collect::<Option<Vec<_>>>()?
            .join(".");
        format!("{prefix}.{stem}")
    } else {
        stem
    };
    Some((name, kind, range))
}

pub(crate) fn folds(
    document: &Document,
    encoding: Encoding,
    capabilities: &FoldingRangeClientCapabilities,
) -> Vec<FoldingRange> {
    let lines = document.lines();
    let line_only = capabilities.line_folding_only.unwrap_or(false);
    let limit = capabilities
        .range_limit
        .map_or(usize::MAX, |limit| limit as usize);
    let mut ranges = BTreeMap::new();
    for node in document.syntax().descendants() {
        let closing = match node.kind() {
            K::BlockExpr
            | K::ConstructExpr
            | K::MemberList
            | K::ObjectType
            | K::ObjectPattern
            | K::MatchExpr
            | K::CatchClause => K::RBrace,
            K::ListExpr | K::ListPattern | K::TupleType => K::RBracket,
            K::ArgList | K::ParamList => K::RParen,
            K::StringExpr => K::StringClose,
            _ => continue,
        };
        let Some(last) = node.last_token().filter(|token| token.kind() == closing) else {
            continue;
        };
        // Delimiters and other code outside the folded region stay visible.
        let start = lines.position(u32::from(node.text_range().start()) as usize, encoding);
        let end = lines.position(u32::from(last.text_range().start()) as usize, encoding);
        let end_line = if line_only {
            end.line.saturating_sub(1)
        } else {
            end.line
        };
        if start.line < end_line {
            let fold = FoldingRange {
                start_line: start.line,
                end_line,
                end_character: (!line_only).then_some(end.character),
                ..Default::default()
            };
            ranges
                .entry((start.line, end_line, fold.end_character))
                .or_insert(fold);
        }
    }
    ranges.into_values().take(limit).collect()
}

pub(crate) fn selections(
    document: &Document,
    encoding: Encoding,
    positions: &[Position],
) -> Option<Vec<SelectionRange>> {
    let tree = document.syntax();
    let lines = document.lines();
    positions
        .iter()
        .map(|&position| {
            let offset = u32::try_from(lines.offset(position, encoding)?)
                .ok()?
                .into();
            let tokens = tree.token_at_offset(offset);
            let token = tokens
                .clone()
                .right_biased()
                .filter(|token| !token.kind().is_trivia())
                .or_else(|| tokens.left_biased());
            let Some(token) = token else {
                return Some(SelectionRange {
                    range: lines.range(tree.text_range(), encoding),
                    parent: None,
                });
            };
            Some(selection(&lines, encoding, token))
        })
        .collect()
}

fn selection(lines: &Lines<'_>, encoding: Encoding, token: SyntaxToken) -> SelectionRange {
    let ranges = std::iter::once(SyntaxElement::Token(token.clone()))
        .chain(token.parent_ancestors().map(SyntaxElement::Node))
        .map(|element| element.text_range());
    let mut ranges: Vec<_> = ranges.collect();
    ranges.dedup();
    // Preserve the nearest expansions and the whole file.
    if ranges.len() > MAX_HIERARCHY_DEPTH {
        ranges.drain(MAX_HIERARCHY_DEPTH - 1..ranges.len() - 1);
    }
    let mut parent = None;
    for range in ranges.into_iter().rev() {
        parent = Some(Box::new(SelectionRange {
            range: lines.range(range, encoding),
            parent,
        }));
    }
    *parent.expect("the selected token supplies a range")
}

#[cfg(test)]
mod tests {
    use super::*;

    // The nested outline is an independent reference for both flat views.
    #[allow(deprecated)] // The symbol type still requires initialization of this field.
    fn flattened(symbols: Vec<DocumentSymbol>, uri: &Uri) -> Vec<SymbolInformation> {
        fn flatten(
            symbols: Vec<DocumentSymbol>,
            uri: &Uri,
            container: Option<&str>,
            result: &mut Vec<SymbolInformation>,
        ) {
            for symbol in symbols {
                result.push(SymbolInformation {
                    name: symbol.name.clone(),
                    kind: symbol.kind,
                    tags: symbol.tags,
                    deprecated: None,
                    location: Location::new(uri.clone(), symbol.selection_range),
                    container_name: container.map(str::to_owned),
                });
                if let Some(children) = symbol.children {
                    flatten(children, uri, Some(&symbol.name), result);
                }
            }
        }

        let mut flat = Vec::new();
        flatten(symbols, uri, None, &mut flat);
        flat
    }

    #[test]
    fn deep_outlines_survive_json_decoding_with_all_symbols_in_source_order() {
        let text: String = (0..96).map(|i| format!("item{} = {{\r\n", i % 7)).collect();
        let text = format!("{text}last = 1\r\n{}after = 2\r\n", "}\r\n".repeat(96));
        let uri: Uri = "file:///project/pkg.gcsl".parse().unwrap();
        let document = Document::new(uri, text, 1);
        let nested = symbols(&document, Encoding::Utf16, true);
        let bytes = serde_json::to_vec(&nested).unwrap();
        let decoded: Vec<DocumentSymbol> = serde_json::from_slice(&bytes).unwrap();
        let lines = document.lines();
        let mut pending: Vec<_> = decoded.iter().rev().collect();
        let mut count = 0;
        for node in document.syntax().descendants() {
            let Some((name, kind, selection)) = declaration(&node) else {
                continue;
            };
            let symbol = pending.pop().expect("each declaration has a symbol");
            assert_eq!(symbol.name, name);
            assert_eq!(symbol.kind, kind);
            assert_eq!(
                symbol.range,
                lines.range(node.text_range(), Encoding::Utf16)
            );
            assert_eq!(
                symbol.selection_range,
                lines.range(selection, Encoding::Utf16)
            );
            if let Some(children) = &symbol.children {
                pending.extend(children.iter().rev());
            }
            count += 1;
        }
        assert_eq!(count, 98);
        assert!(pending.is_empty());
    }

    #[test]
    fn flat_symbols_preserve_the_outline_and_local_container_names_during_edits() {
        let source = concat!(
            "fn outer() {\r\n",
            "    let box = { label = \"📦\"; fn inner() { 1 } }\r\n",
            "    box\r\n",
            "}\r\n",
            "type Box = { n: Int }\n",
            "impl Box { fn get(): Int { this.n } }\n",
            "fn io.run() { let { n } = Box{ n = 1 }; n }\n",
        );
        let uri: Uri = "file:///project/pkg.gcsl".parse().unwrap();
        for end in (0..=source.len()).filter(|&i| source.is_char_boundary(i)) {
            let document = Document::new(uri.clone(), source[..end].to_owned(), 1);
            let tree = document.syntax();
            let lines = document.lines();
            for encoding in [Encoding::Utf8, Encoding::Utf16] {
                let mut expected = flattened(outline(&tree, &lines, encoding), &uri);
                assert_eq!(
                    flat_symbols(&tree, &lines, &uri, encoding, false),
                    expected,
                    "flat document at {end}",
                );
                expected.retain(|symbol| {
                    symbol.kind != SymbolKind::VARIABLE || symbol.container_name.is_none()
                });
                let workspace = workspace_symbols(&tree, &document.text, &uri, encoding);
                assert_eq!(workspace, expected, "workspace at {end}");
                if end == source.len() {
                    assert!(workspace.iter().any(|symbol| {
                        symbol.name == "inner" && symbol.container_name.as_deref() == Some("box")
                    }));
                }
            }
        }
    }
}
