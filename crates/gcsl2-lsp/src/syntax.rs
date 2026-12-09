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

pub(crate) fn symbols(
    document: &Document,
    encoding: Encoding,
    hierarchical: bool,
) -> DocumentSymbolResponse {
    let symbols = outline(&document.syntax(), &Lines::new(&document.text), encoding);
    if hierarchical {
        return DocumentSymbolResponse::Nested(symbols);
    }

    DocumentSymbolResponse::Flat(flatten_symbols(symbols, &document.uri))
}

pub(crate) fn workspace_symbols(
    tree: &SyntaxNode,
    text: &str,
    uri: &Uri,
    encoding: Encoding,
) -> Vec<SymbolInformation> {
    flatten_symbols(outline(tree, &Lines::new(text), encoding), uri)
}

#[allow(deprecated)] // The symbol type still requires initialization of this field.
fn flatten_symbols(symbols: Vec<DocumentSymbol>, uri: &Uri) -> Vec<SymbolInformation> {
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
    let lines = Lines::new(&document.text);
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
    let lines = Lines::new(&document.text);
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
    // Deep expressions can exceed the JSON nesting limit in clients. Preserve
    // the nearest expansions and the whole file in that case.
    const MAX_RANGES: usize = 48;
    if ranges.len() > MAX_RANGES {
        ranges.drain(MAX_RANGES - 1..ranges.len() - 1);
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
