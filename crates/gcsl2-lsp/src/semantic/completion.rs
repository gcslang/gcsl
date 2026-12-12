//! Rank checker and syntax suggestions in a single completion list.

use gcsl2::{Candidate, Origin, Place, Role, TextSize};
use lsp_types::{
    CompletionItem, CompletionItemKind, CompletionList, CompletionTextEdit, Documentation,
    InsertTextFormat, Range, TextEdit,
};

use super::{View, signature_label};

const MAX_RESULTS: usize = 200;

pub(super) fn complete(
    view: &View<'_>,
    parse: &gcsl2::Parse,
    at: TextSize,
    snippets: bool,
) -> CompletionList {
    let suggestions = view.analysis.completions_with_parse(parse, view.file, at);
    let source = view.sources.file(view.file).text();
    let typed = suggestions.typed.range;
    let start = usize::from(typed.start());
    let end = usize::from(typed.end());
    let prefix = &source[start..end];
    let query = prefix.trim_matches('`');
    let folded = query.to_lowercase();
    let before = source[..start].rsplit(['\n', '\r']).next().unwrap_or("");
    let after = source[end..].trim_start_matches([' ', '\t']);
    let import_prefix = if suggestions.place == Place::ImportPath {
        before
            .split_whitespace()
            .last()
            .filter(|word| word.ends_with('/'))
            .unwrap_or("")
    } else {
        ""
    };
    let range = view.lines.range(typed, view.encoding);
    let mut offers = Vec::new();
    for candidate in &suggestions.candidates {
        if matches!(
            candidate.origin,
            Origin::Keyword | Origin::StringArgument { .. }
        ) && prefix.starts_with('`')
        {
            continue;
        }
        let Some(name) = candidate.name.strip_prefix(import_prefix) else {
            continue;
        };
        // At an unquoted prefix such as compile(de, match the contents
        // but still insert the complete, properly escaped string.
        let name = if matches!(candidate.origin, Origin::StringArgument { .. })
            && !prefix.starts_with('"')
        {
            name.strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(name)
        } else {
            name
        };
        if let Some(quality) = quality(name, query, &folded) {
            let contextual = matches!(
                candidate.origin,
                Origin::Parameter
                    | Origin::ExpectedField
                    | Origin::Case
                    | Origin::StringArgument { .. }
            );
            let rank = if contextual {
                0
            } else if candidate.origin == Origin::Keyword {
                2
            } else {
                1
            };
            offers.push(((quality, rank), Offer::Candidate(candidate, name)));
        }
    }
    if suggestions.place == Place::Name && !prefix.starts_with('`') {
        let statement = before.trim().is_empty() || before.trim_end().ends_with(['{', ';']);
        for keyword in KEYWORDS
            .iter()
            .filter(|keyword| statement || !keyword.statement_only)
        {
            if let Some(quality) = quality(keyword.name, query, &folded) {
                offers.push(((quality, 2), Offer::Keyword(keyword)));
            }
        }
    }
    // Stable sorting preserves the checker's nearest-first order among
    // candidates that match equally well.
    offers.sort_by_key(|(rank, _)| *rank);
    let is_incomplete = offers.len() > MAX_RESULTS;
    let items = offers
        .into_iter()
        .take(MAX_RESULTS)
        .enumerate()
        .map(|(index, (_, offer))| {
            let mut item = match offer {
                Offer::Candidate(
                    Candidate {
                        origin: Origin::StringArgument { replace },
                        name,
                        ..
                    },
                    filter,
                ) => CompletionItem {
                    label: name.to_string(),
                    kind: Some(CompletionItemKind::VALUE),
                    filter_text: Some(filter.to_owned()),
                    text_edit: Some(edit(
                        view.lines.range(replace.range, view.encoding),
                        name.to_string(),
                    )),
                    ..Default::default()
                },
                Offer::Candidate(candidate, name) => candidate_item(
                    candidate,
                    name,
                    &suggestions.place,
                    after,
                    prefix.starts_with('`'),
                    range,
                ),
                Offer::Keyword(keyword) => keyword.item(range, snippets),
            };
            item.sort_text = Some(format!("{index:03}"));
            item
        })
        .collect();
    CompletionList {
        is_incomplete,
        items,
    }
}

enum Offer<'a> {
    Candidate(&'a Candidate, &'a str),
    Keyword(&'a Keyword),
}

fn quality(name: &str, query: &str, folded: &str) -> Option<u8> {
    if name == query {
        Some(0)
    } else if query.is_empty() || name.starts_with(query) {
        Some(1)
    } else if starts_with_folded(name, folded) {
        Some(2)
    } else {
        None
    }
}

// Avoid allocating a lowercase copy of each rejected ASCII spelling.
// For Unicode, lowercasing can change the byte length or depend on
// neighboring letters. Keep using the whole spelling in that case.
fn starts_with_folded(name: &str, folded: &str) -> bool {
    if name.is_ascii() {
        name.as_bytes()
            .get(..folded.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(folded.as_bytes()))
    } else {
        name.to_lowercase().starts_with(folded)
    }
}

fn candidate_item(
    candidate: &Candidate,
    name: &str,
    place: &Place,
    after: &str,
    quoted: bool,
    range: Range,
) -> CompletionItem {
    let keyword = candidate.origin == Origin::Keyword;
    let receiver = name == "this" && candidate.role == Some(Role::Parameter) && !quoted;
    let spelling = if matches!(place, Place::ImportPath)
        || candidate.origin == Origin::Case
        || keyword
        || receiver
    {
        name.to_owned()
    } else if let Some((kind, definition)) = name.split_once('@') {
        // A quoted name cannot contain `@`. Quote each part that needs it
        // when offering a full key before the separator is written.
        let kind = kind
            .split("::")
            .map(gcsl2_syntax::name::display)
            .collect::<Vec<_>>()
            .join("::");
        format!("{kind}@{}", definition_spelling(definition))
    } else if *place == Place::Kinded {
        definition_spelling(name)
    } else {
        gcsl2_syntax::name::display(name).into_owned()
    };
    let (suffix, already_written) = match candidate.origin {
        Origin::Parameter | Origin::ExpectedField => (" =", after.starts_with('=')),
        Origin::Case => (" =>", after.starts_with("=>")),
        _ => ("", true),
    };
    let label = format!("{spelling}{suffix}");
    let insertion = if already_written {
        spelling
    } else {
        format!("{label} ")
    };
    let filter = if quoted {
        format!("`{name}")
    } else {
        name.to_owned()
    };
    let mut detail = candidate
        .signature
        .as_ref()
        .map(|signature| signature_label(None, signature).0)
        .or_else(|| candidate.ty.as_ref().map(|ty| ty.full.to_string()));
    if let Some(hidden) = &candidate.hides {
        detail = Some(match detail {
            Some(ty) => format!("{ty} (hides method {hidden})"),
            None => format!("hides method {hidden}"),
        });
    }
    let kind = if keyword {
        Some(CompletionItemKind::KEYWORD)
    } else {
        candidate.role.map(item_kind)
    };
    CompletionItem {
        label,
        filter_text: Some(filter),
        kind,
        detail,
        documentation: candidate.documentation.clone().map(Documentation::String),
        text_edit: Some(edit(range, insertion)),
        ..Default::default()
    }
}

fn definition_spelling(name: &str) -> String {
    if name.split('.').all(gcsl2_syntax::name::is_plain) {
        name.to_owned()
    } else {
        gcsl2_syntax::name::display(name).into_owned()
    }
}

fn edit(range: Range, text: String) -> CompletionTextEdit {
    CompletionTextEdit::Edit(TextEdit::new(range, text))
}

fn item_kind(role: Role) -> CompletionItemKind {
    match role {
        Role::Local | Role::Parameter | Role::ImportedName => CompletionItemKind::VARIABLE,
        Role::Field | Role::StaticValue => CompletionItemKind::FIELD,
        Role::Function => CompletionItemKind::FUNCTION,
        Role::Method | Role::StaticFunction => CompletionItemKind::METHOD,
        Role::Type | Role::Kind | Role::BuiltIn => CompletionItemKind::CLASS,
        Role::TypeParameter => CompletionItemKind::TYPE_PARAMETER,
        Role::Enum => CompletionItemKind::ENUM,
        Role::EnumMember => CompletionItemKind::ENUM_MEMBER,
        Role::Trait => CompletionItemKind::INTERFACE,
        Role::Directory | Role::ImportedModule => CompletionItemKind::MODULE,
        Role::Property => CompletionItemKind::CONSTANT,
    }
}

struct Keyword {
    name: &'static str,
    statement_only: bool,
    template: Option<&'static str>,
}

impl Keyword {
    const fn word(name: &'static str) -> Self {
        Self {
            name,
            statement_only: false,
            template: None,
        }
    }

    const fn template(name: &'static str, text: &'static str, statement_only: bool) -> Self {
        Self {
            name,
            statement_only,
            template: Some(text),
        }
    }

    fn item(&self, range: Range, snippets: bool) -> CompletionItem {
        let template = self.template.filter(|_| snippets);
        CompletionItem {
            label: self.name.into(),
            kind: Some(if template.is_some() {
                CompletionItemKind::SNIPPET
            } else {
                CompletionItemKind::KEYWORD
            }),
            insert_text_format: template.map(|_| InsertTextFormat::SNIPPET),
            text_edit: Some(edit(range, template.unwrap_or(self.name).into())),
            ..Default::default()
        }
    }
}

const KEYWORDS: &[Keyword] = &[
    Keyword::template("fn", "fn ${1:name}($2) { ${3:none} }$0", true),
    Keyword::template("let", "let ${1:name} = ${2:value}$0", true),
    Keyword::template("type", "type ${1:Name} = ${2:Type}$0", true),
    Keyword::template("import", "import ${1:name} from ${2:path}$0", true),
    Keyword::template("export", "export ${1:name} from ${2:path}$0", true),
    Keyword::template("impl", "impl ${1:Type} { $0 }", true),
    Keyword::template("if", "if ${1:condition} { ${2:none} }$0", false),
    Keyword::template(
        "match",
        "match ${1:value} { ${2:else} => ${3:none} }$0",
        false,
    ),
    Keyword::template("for", "for ${1:item} in ${2:items} { ${3:none} }$0", false),
    Keyword::template("while", "while ${1:condition} { ${2:none} }$0", false),
    Keyword::word("assert"),
    Keyword::word("break"),
    Keyword::word("continue"),
    Keyword::word("false"),
    Keyword::word("none"),
    Keyword::word("not"),
    Keyword::word("return"),
    Keyword::word("true"),
    Keyword::word("try"),
    Keyword::word("typeof"),
];

#[cfg(test)]
mod tests {
    use super::quality;

    #[test]
    fn prefix_ranks_match_whole_name_lowercasing() {
        for name in [
            "", "lib", "Lib-ssl", "LIB", "kernel", "München", "İzmir", "ΟΣ", "🙂",
        ] {
            for query in [
                "",
                "L",
                "lib",
                "LIB",
                "lib-ssl64",
                "K",
                "MÜ",
                "i",
                "İ",
                "ος",
                "🙂",
            ] {
                let folded = query.to_lowercase();
                let expected = if name == query {
                    Some(0)
                } else if name.starts_with(query) {
                    Some(1)
                } else if name.to_lowercase().starts_with(&folded) {
                    Some(2)
                } else {
                    None
                };
                assert_eq!(
                    quality(name, query, &folded),
                    expected,
                    "{name:?} {query:?}"
                );
            }
        }
    }
}
