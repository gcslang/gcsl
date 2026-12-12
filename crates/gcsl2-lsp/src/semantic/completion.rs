//! Rank checker and syntax suggestions in a single completion list.

use gcsl2::diagnostics::TextRange;
use gcsl2::{Candidate, Origin, Place, Role, TextSize};
use gcsl2_syntax::name::BindingSite;
use gcsl2_syntax::{SyntaxKind as K, SyntaxToken};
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
    let source = view.sources.file(view.file).text();
    let pattern = |range: TextRange| {
        let prefix = &source[usize::from(range.start())..usize::from(range.end())];
        let query = prefix.trim_matches('`');
        (prefix, query, query.to_lowercase())
    };
    // Visible names all rank alike within each match quality. The first
    // MAX_RESULTS can reach the menu, and one more tells us it is incomplete.
    // Keep scanning for better matches further down the scope chain.
    let mut counts = [0; 3];
    let mut search = None;
    let suggestions =
        view.analysis
            .completions_filtering_names(parse, view.file, at, |range, name| {
                let (_, query, folded) = search.get_or_insert_with(|| pattern(range));
                let Some(score) = quality(name, query, folded) else {
                    return false;
                };
                let count = &mut counts[usize::from(score)];
                *count += 1;
                *count <= MAX_RESULTS + 1
            });
    let typed = suggestions.typed.range;
    let start = usize::from(typed.start());
    let (prefix, query, folded) = search.unwrap_or_else(|| pattern(typed));
    // A dotted key may quote individual components. Match the name as
    // stored, then keep the typed spelling for the editor's own filter.
    let unquoted_path =
        (suggestions.place == Place::Kinded && query.contains('`')).then(|| query.replace('`', ""));
    let (query, folded) = match unquoted_path.as_deref() {
        Some(name) => (name, name.to_lowercase()),
        None => (query, folded),
    };
    let before = source[..start].rsplit(['\n', '\r']).next().unwrap_or("");
    let context = edit_context(parse, typed, &suggestions.place);
    let after = source[usize::from(context.next)..].trim_start_matches([' ', '\t']);
    let import_prefix = if suggestions.place == Place::ImportPath {
        before
            .split_whitespace()
            .last()
            .filter(|word| word.ends_with('/'))
            .unwrap_or("")
    } else {
        ""
    };
    let range = view.lines.range(context.name, view.encoding);
    let key = context.key.map(|key| view.lines.range(key, view.encoding));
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
        // Cases are ready-to-insert patterns, so a quoted family already
        // includes the opening backtick removed from the search query.
        let search_name = if candidate.origin == Origin::Case {
            name.trim_start_matches('`')
        } else {
            name
        };
        if let Some(quality) = quality(search_name, query, &folded) {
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
                    key.filter(|_| name.contains('@')).unwrap_or(range),
                    &context,
                ),
                Offer::Keyword(keyword) => keyword.item(range, snippets),
            };
            if unquoted_path.is_some()
                && let Offer::Candidate(_, name) = offer
                && let Some(rest) = name.strip_prefix(query)
            {
                item.filter_text = Some(format!("{prefix}{rest}"));
            }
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

struct EditContext {
    name: TextRange,
    // At te|st@boots the kind alone replaces "test", but a full key
    // such as "test@other" replaces "test@boots".
    key: Option<TextRange>,
    next: TextSize,
    site: BindingSite,
    separate_member: bool,
}

fn closed_name(token: &SyntaxToken) -> bool {
    token.kind() == K::Ident
        || token.kind() == K::QuotedIdent && token.text().len() > 1 && token.text().ends_with('`')
}

/// A definition key ends with a dotted path in an expression. In an
/// import only a single name follows @, possibly followed by an alias.
fn kinded_end(at: &SyntaxToken) -> Option<TextSize> {
    let parent = at.parent()?;
    let last = match parent.kind() {
        K::ImportItem => at
            .next_token()
            .filter(closed_name)
            .unwrap_or_else(|| at.clone()),
        K::KindedName | K::KindedField => parent.last_token()?,
        _ => return None,
    };
    (closed_name(&last) || last.kind() == K::At).then(|| last.text_range().end())
}

/// An offered case includes its whole enum path, e.g. State::Ready.
/// A single-line completion must never eat a line break in a broken arm.
fn case_end(token: &SyntaxToken, typed: TextRange) -> Option<SyntaxToken> {
    let path = token
        .parent_ancestors()
        .take(2)
        .find(|n| n.kind() == K::Path)?;
    if typed.is_empty()
        || path.text_range().start() != typed.start()
        || path.text().contains_char('\n')
        || path.text().contains_char('\r')
    {
        return None;
    }
    path.last_token()
        .filter(|t| closed_name(t) || t.kind() == K::ColonColon)
}

/// Filter by the prefix before the cursor, but replace the whole name.
/// The token after it (ignoring comments and whitespace) tells us whether
/// a named argument or a match arm already has its separator.
fn edit_context(parse: &gcsl2::Parse, typed: TextRange, place: &Place) -> EditContext {
    let mut edit = EditContext {
        name: typed,
        key: None,
        next: typed.end(),
        site: match place {
            Place::ImportName { .. } => BindingSite::Import,
            Place::Member { .. } => BindingSite::Member,
            _ => BindingSite::Expression,
        },
        separate_member: false,
    };
    let root = parse.syntax();
    let token_at = |offset| {
        if offset >= root.text_range().end() {
            return None;
        }
        root.covering_element(TextRange::at(offset, 1.into()))
            .into_token()
    };
    if let Place::Member { receiver } = place
        && let Some(dot) = token_at(receiver.range.end())
        && dot.kind() == K::Dot
        && dot.text_range().end() == typed.start()
        && matches!(
            root.covering_element(receiver.range).kind(),
            K::KindedName | K::KindedField
        )
    {
        // Gluing a name to this dot would extend the definition key.
        // Insert a space to read the member on the function itself.
        edit.separate_member = true;
    }
    if *place == Place::Kinded {
        // The typed prefix starts immediately after @, even for a
        // dotted name. Do not shorten it if the last quote is missing.
        if let Some(at) = typed.start().checked_sub(1.into()).and_then(token_at) {
            if at.parent().is_some_and(|p| p.kind() == K::ImportItem) {
                edit.site = BindingSite::Import;
            }
            if let Some(end) = kinded_end(&at) {
                edit.name = TextRange::new(typed.start(), typed.end().max(end));
                edit.next = edit.name.end();
            }
        }
        return edit;
    }
    let Some(token) = token_at(typed.end()) else {
        return edit;
    };
    let arm = matches!(place, Place::MatchArm { .. } | Place::CatchArm { .. });
    let mut next = if arm && let Some(last) = case_end(&token, typed) {
        edit.name = typed.cover(last.text_range());
        last.next_token()
    } else if token.text_range().start() < typed.end() {
        let next = token.next_token();
        let provider = *place == Place::ExternProvider
            && token.kind() == K::StringContent
            && next.as_ref().is_some_and(|t| t.kind() == K::StringClose);
        if !closed_name(&token) && !provider {
            // An unclosed quote can have consumed the rest of the line.
            return edit;
        }
        edit.name = typed.cover(token.text_range());
        next
    } else {
        Some(token)
    };
    if let Some(at) = next.as_ref().filter(|t| t.kind() == K::At)
        && let Some(end) = kinded_end(at)
    {
        edit.key = Some(TextRange::new(typed.start(), end));
    }
    if arm || matches!(place, Place::Argument { .. } | Place::Field { .. }) {
        while let Some(trivia) = next.as_ref().filter(|t| t.kind().is_trivia()) {
            next = trivia.next_token();
        }
    }
    edit.next = next.map_or(edit.name.end(), |t| t.text_range().start());
    edit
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
    context: &EditContext,
) -> CompletionItem {
    let keyword = candidate.origin == Origin::Keyword;
    let receiver = name == "this" && candidate.role == Some(Role::Parameter) && !quoted;
    let spelling = if matches!(place, Place::ImportPath)
        || candidate.origin == Origin::Case
        || keyword
        || receiver
    {
        name.to_owned()
    } else if *place == Place::Kinded {
        gcsl2_syntax::name::display_definition(name, context.site).into_owned()
    } else {
        gcsl2_syntax::name::display_binding(name, context.site).into_owned()
    };
    let (suffix, already_written) = match candidate.origin {
        Origin::Parameter | Origin::ExpectedField => (" =", after.starts_with('=')),
        Origin::Case => (" =>", after.starts_with("=>")),
        _ => ("", true),
    };
    let label = format!("{spelling}{suffix}");
    let insertion = if context.separate_member {
        format!(" {spelling}")
    } else if already_written {
        spelling
    } else {
        format!("{label} ")
    };
    let filter = if quoted && !name.starts_with('`') {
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
    Keyword::template("defer", "defer ${1:cleanup}($2)$0", true),
    Keyword::template("parallel", "parallel { ${1:name} = ${2:value} }$0", false),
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
