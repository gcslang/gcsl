//! LSP features backed by GCSL 2's recorded analysis.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use gcsl2::diagnostics::FileId;
use gcsl2::{Access, Analysis, Role, Signature, SourceMap, Symbol, TextSize};
use lsp_server::{ErrorCode, Request, RequestId, Response};
use lsp_types::request::{
    Completion as CompletionRequest, DocumentHighlightRequest, GotoDeclaration, GotoDefinition,
    GotoImplementation, GotoTypeDefinition, HoverRequest, InlayHintRequest, Request as LspRequest,
    SemanticTokensFullRequest, SignatureHelpRequest,
};
use lsp_types::{
    DocumentHighlight, DocumentHighlightKind, Documentation, Hover, HoverContents, InlayHint,
    InlayHintKind, InlayHintLabel, InlayHintParams, Location, MarkupContent, MarkupKind,
    ParameterInformation, ParameterLabel, Position, Range, SemanticToken, SemanticTokenModifier,
    SemanticTokenType, SemanticTokens, SemanticTokensFullOptions, SemanticTokensLegend,
    SemanticTokensOptions, SemanticTokensParams, SignatureHelp, SignatureInformation,
    TextDocumentPositionParams, Uri,
};

use crate::analysis::Document;
use crate::source::{Encoding, Lines, file_path};

mod completion;
mod evaluation;
pub(crate) mod worker;

#[derive(Clone, Copy, Default)]
pub(crate) struct ClientOptions {
    pub(crate) hover_markdown: bool,
    pub(crate) completion_snippets: bool,
    pub(crate) evaluation_hover: bool,
    pub(crate) evaluation_hints: bool,
}

pub(crate) fn supports(method: &str) -> bool {
    matches!(
        method,
        HoverRequest::METHOD
            | evaluation::METHOD
            | CompletionRequest::METHOD
            | SignatureHelpRequest::METHOD
            | GotoDeclaration::METHOD
            | GotoDefinition::METHOD
            | GotoTypeDefinition::METHOD
            | GotoImplementation::METHOD
            | DocumentHighlightRequest::METHOD
            | InlayHintRequest::METHOD
            | SemanticTokensFullRequest::METHOD
    )
}

pub(crate) struct Query {
    pub(crate) id: RequestId,
    pub(crate) uri: Uri,
    kind: Kind,
}

enum Kind {
    Hover(Position),
    ExplainEvaluation(Position),
    Completion(Position),
    Signature(Position),
    Jump(Position, Navigation),
    Highlight(Position),
    Hints(Range),
    Tokens,
}

#[derive(Clone, Copy)]
enum Navigation {
    Declaration,
    Definition,
    TypeDefinition,
    Implementation,
}

impl Query {
    pub(crate) fn parse(request: Request) -> Result<Self, Response> {
        let Request { id, method, params } = request;
        let query = match method.as_str() {
            InlayHintRequest::METHOD => serde_json::from_value::<InlayHintParams>(params)
                .map(|p| (p.text_document.uri, Kind::Hints(p.range))),
            SemanticTokensFullRequest::METHOD => {
                serde_json::from_value::<SemanticTokensParams>(params)
                    .map(|p| (p.text_document.uri, Kind::Tokens))
            }
            _ => serde_json::from_value::<TextDocumentPositionParams>(params).map(|p| {
                let kind = match method.as_str() {
                    HoverRequest::METHOD => Kind::Hover(p.position),
                    evaluation::METHOD => Kind::ExplainEvaluation(p.position),
                    CompletionRequest::METHOD => Kind::Completion(p.position),
                    SignatureHelpRequest::METHOD => Kind::Signature(p.position),
                    GotoDeclaration::METHOD => Kind::Jump(p.position, Navigation::Declaration),
                    GotoDefinition::METHOD => Kind::Jump(p.position, Navigation::Definition),
                    GotoTypeDefinition::METHOD => {
                        Kind::Jump(p.position, Navigation::TypeDefinition)
                    }
                    GotoImplementation::METHOD => {
                        Kind::Jump(p.position, Navigation::Implementation)
                    }
                    DocumentHighlightRequest::METHOD => Kind::Highlight(p.position),
                    _ => unreachable!("unsupported semantic request"),
                };
                (p.text_document.uri, kind)
            }),
        };
        match query {
            Ok((uri, kind)) => Ok(Self { id, uri, kind }),
            Err(error) => Err(Response::new_err(
                id,
                ErrorCode::InvalidParams as i32,
                error.to_string(),
            )),
        }
    }

    pub(crate) fn answer(
        self,
        sources: &SourceMap,
        analysis: &Analysis,
        file: Option<FileId>,
        document: &Document,
        encoding: Encoding,
        options: ClientOptions,
    ) -> Response {
        let Some(file) = file else {
            return Response::new_ok(self.id, ());
        };
        let view = View {
            analysis,
            sources,
            file,
            encoding,
            lines: document.lines(),
        };
        let offset = |pos| {
            view.lines
                .offset(pos, encoding)
                .and_then(|offset| u32::try_from(offset).ok())
                .map(TextSize::from)
        };
        match self.kind {
            Kind::Hover(pos) => {
                Response::new_ok(self.id, offset(pos).and_then(|at| view.hover(at, options)))
            }
            Kind::ExplainEvaluation(pos) => Response::new_ok(
                self.id,
                offset(pos).and_then(|at| view.explain_evaluation(at)),
            ),
            Kind::Completion(pos) => Response::new_ok(
                self.id,
                offset(pos).map(|at| {
                    completion::complete(&view, document.parse(), at, options.completion_snippets)
                }),
            ),
            Kind::Signature(pos) => {
                Response::new_ok(self.id, offset(pos).and_then(|at| view.signature_help(at)))
            }
            Kind::Jump(pos, to) => {
                Response::new_ok(self.id, offset(pos).map(|at| view.locations(at, to)))
            }
            Kind::Highlight(pos) => {
                Response::new_ok(self.id, offset(pos).map(|at| view.highlights(at)))
            }
            Kind::Hints(range) => {
                let mut hints = view.hints(range);
                if options.evaluation_hints {
                    view.add_evaluation_hints(range, &mut hints);
                }
                Response::new_ok(self.id, hints)
            }
            Kind::Tokens => Response::new_ok(self.id, view.tokens()),
        }
    }
}

struct View<'a> {
    analysis: &'a Analysis,
    sources: &'a SourceMap,
    file: FileId,
    encoding: Encoding,
    lines: Lines<'a>,
}

impl View<'_> {
    fn hover(&self, at: TextSize, options: ClientOptions) -> Option<Hover> {
        let markdown = options.hover_markdown;
        let occurrence = self.analysis.occurrence_at(self.file, at);
        let (label, documentation, span) = if let Some(occurrence) = occurrence {
            let symbol = self.analysis.symbol(occurrence.symbol);
            let definition = self
                .analysis
                .symbol(self.analysis.definition(occurrence.symbol));
            let documentation = symbol
                .documentation
                .as_deref()
                .or(definition.documentation.as_deref());
            let ty = self.analysis.type_at(occurrence.span);
            let name = || symbol.written_name(self.sources).unwrap_or(&symbol.name);
            let label = if occurrence.access == Access::Write {
                ty.map_or_else(
                    || name().to_owned(),
                    |ty| format!("{}: {}", name(), ty.full),
                )
            } else if let Some(signature) =
                symbol.signature.as_ref().or(definition.signature.as_ref())
            {
                let mut label = String::new();
                for property in definition.properties() {
                    let written = &self.sources.file(property.file).text()[property.range];
                    label.push_str(written);
                    label.push('\n');
                }
                let head = signature_head(symbol, definition);
                label.push_str(&signature_label(Some((head, self.sources)), signature).0);
                label
            } else if let Some(ty) = ty.or(symbol.ty.as_ref()).or(definition.ty.as_ref()) {
                format!("{}: {}", name(), ty.full)
            } else {
                name().to_owned()
            };
            (label, documentation, occurrence.span)
        } else if let Some((span, ty)) = self.analysis.type_at_offset(self.file, at) {
            (ty.full.to_string(), None, span)
        } else if options.evaluation_hover {
            // A statement such as `defer` has no type of its own, but
            // still has an explanation at the keyword.
            let span = self.analysis.explain_evaluation(self.file, at).next()?.at;
            let keyword = &self.sources.file(span.file).text()[span.range];
            (keyword.to_owned(), None, span)
        } else {
            return None;
        };
        let mut value = if markdown {
            let longest = label.split(|ch| ch != '`').map(str::len).max().unwrap_or(0);
            let fence = "`".repeat((longest + 1).max(3));
            format!("{fence}gcsl2\n{label}\n{fence}")
        } else {
            label
        };
        if let Some(doc) = documentation {
            value.push_str("\n\n");
            value.push_str(doc);
        }
        let range = if options.evaluation_hover {
            self.add_evaluation_hover(at, markdown, &mut value)
        } else {
            None
        };
        Some(Hover {
            contents: HoverContents::Markup(MarkupContent {
                kind: if markdown {
                    MarkupKind::Markdown
                } else {
                    MarkupKind::PlainText
                },
                value,
            }),
            range: Some(range.unwrap_or_else(|| self.lines.range(span.range, self.encoding))),
        })
    }

    fn signature_help(&self, at: TextSize) -> Option<SignatureHelp> {
        let found = self.analysis.call_at(self.file, at)?;
        let call = found.call;
        let symbol = call.symbol.map(|id| self.analysis.symbol(id));
        let documentation = symbol
            .and_then(|symbol| symbol.documentation.as_ref())
            .or_else(|| {
                let definition = self.analysis.definition(call.symbol?);
                self.analysis.symbol(definition).documentation.as_ref()
            })
            .cloned()
            .map(Documentation::String);
        let signature = call.instantiated.as_deref().unwrap_or(&call.signature);
        let head = call.symbol.map(|id| {
            signature_head(
                self.analysis.symbol(id),
                self.analysis.symbol(self.analysis.definition(id)),
            )
        });
        let (label, parameters) = signature_label(head.map(|s| (s, self.sources)), signature);
        let active = found
            .parameter
            .filter(|&index| index < parameters.len())
            .and_then(|index| u32::try_from(index).ok());
        Some(SignatureHelp {
            signatures: vec![SignatureInformation {
                label,
                documentation,
                // Older clients default to highlighting the first parameter
                // when the active one is omitted. The label alone stays
                // useful when the checker cannot map an argument.
                parameters: active.map(|_| parameters),
                active_parameter: active,
            }],
            active_signature: Some(0),
            active_parameter: active,
        })
    }

    fn locations(&self, at: TextSize, to: Navigation) -> Vec<Location> {
        let symbol = || {
            self.analysis
                .occurrence_at(self.file, at)
                .map(|occurrence| occurrence.symbol)
        };
        let spans = match to {
            Navigation::Declaration => {
                symbol().map_or_else(Vec::new, |id| self.analysis.symbol(id).declared.clone())
            }
            Navigation::Definition => self
                .analysis
                .occurrences_at(self.file, at)
                .into_iter()
                .flat_map(|occurrence| {
                    self.analysis
                        .symbol(self.analysis.definition(occurrence.symbol))
                        .declared
                        .iter()
                        .copied()
                })
                .collect(),
            Navigation::TypeDefinition => symbol()
                .and_then(|id| self.analysis.type_definition(id))
                .into_iter()
                .flat_map(|ty| self.analysis.symbol(ty).declared.iter().copied())
                .collect(),
            Navigation::Implementation => symbol()
                .into_iter()
                .flat_map(|id| {
                    self.analysis
                        .implementations(id)
                        .into_iter()
                        .map(|implementation| implementation.span)
                })
                .collect(),
        };
        // A field in a union can have thousands of declarations in a
        // single imported file. Parse its URI and scan its lines once.
        let mut files = HashMap::new();
        let mut seen = HashSet::new();
        let mut locations = Vec::new();
        let many = spans.len() > 16;
        for span in spans {
            let source = self.sources.file(span.file);
            let file = files.entry(span.file).or_insert_with(|| {
                let uri = source.name().parse::<Uri>().ok()?;
                file_path(&uri)?;
                let lines = (span.file != self.file).then(|| Lines::new(source.text()));
                Some((uri, lines))
            });
            let Some((uri, lines)) = file.as_ref() else {
                continue;
            };
            let lines = lines.as_ref().unwrap_or(&self.lines);
            let range = lines.range(span.range, self.encoding);
            if many && !seen.insert((source.name(), range)) {
                continue;
            }
            let location = Location::new(uri.clone(), range);
            if many || !locations.contains(&location) {
                locations.push(location);
            }
        }
        locations
    }

    fn highlights(&self, at: TextSize) -> Vec<DocumentHighlight> {
        let Some(occurrence) = self.analysis.occurrence_at(self.file, at) else {
            return Vec::new();
        };
        self.analysis
            .occurrences_of(self.file, occurrence.symbol)
            .map(|use_| DocumentHighlight {
                range: self.lines.range(use_.span.range, self.encoding),
                kind: Some(match use_.access {
                    Access::Declaration | Access::Write => DocumentHighlightKind::WRITE,
                    Access::Read | Access::Call => DocumentHighlightKind::READ,
                }),
            })
            .collect()
    }

    fn hints(&self, range: Range) -> Vec<InlayHint> {
        let hints = self.analysis.inlay_hints(self.file);
        self.lines
            .on_lines(hints, range, |hint| usize::from(hint.at.range.end()))
            .iter()
            .filter_map(|hint| {
                if hint.ty.widened.is_empty() {
                    return None;
                }
                let position = self
                    .lines
                    .position(usize::from(hint.at.range.end()), self.encoding);
                if !(range.start..=range.end).contains(&position) {
                    return None;
                }
                Some(InlayHint {
                    position,
                    label: InlayHintLabel::String(format!(": {}", hint.ty.widened)),
                    kind: Some(InlayHintKind::TYPE),
                    padding_left: Some(false),
                    padding_right: Some(false),
                    text_edits: None,
                    tooltip: None,
                    data: None,
                })
            })
            .collect()
    }

    fn tokens(&self) -> SemanticTokens {
        let occurrences = self.analysis.occurrences(self.file);
        let mut ordered = self.lines.ordered_ranges(self.encoding);
        let mut data = Vec::with_capacity(occurrences.len());
        let mut previous = Range::default();
        for occurrence in occurrences {
            let range = ordered(occurrence.span.range);
            if range.start.line != range.end.line
                || range.start >= range.end
                || range.start < previous.end
            {
                continue;
            }
            let delta_line = range.start.line - previous.start.line;
            let delta_start = if delta_line == 0 {
                range.start.character - previous.start.character
            } else {
                range.start.character
            };
            let role = self
                .analysis
                .symbol(self.analysis.definition(occurrence.symbol))
                .role;
            let mut modifiers = u32::from(occurrence.access == Access::Declaration);
            if role == Role::BuiltIn {
                modifiers |= 1 << 1;
            }
            if occurrence.access == Access::Write {
                modifiers |= 1 << 2;
            }
            if matches!(role, Role::StaticFunction | Role::StaticValue) {
                modifiers |= 1 << 3;
            }
            data.push(SemanticToken {
                delta_line,
                delta_start,
                length: range.end.character - range.start.character,
                token_type: token_type(role),
                token_modifiers_bitset: modifiers,
            });
            previous = range;
        }
        SemanticTokens {
            result_id: None,
            data,
        }
    }
}

/// Ordinary imports can introduce an alias. A kind or property keeps the
/// declaration syntax that distinguishes it from an ordinary function.
fn signature_head<'a>(symbol: &'a Symbol, definition: &'a Symbol) -> &'a Symbol {
    if matches!(definition.role, Role::Kind | Role::Property) || definition.kind().is_some() {
        definition
    } else {
        symbol
    }
}

fn signature_label(
    head: Option<(&Symbol, &SourceMap)>,
    signature: &Signature,
) -> (String, Vec<ParameterInformation>) {
    let mut label = head.map_or_else(String::new, |(symbol, sources)| {
        let written = symbol.written_name(sources);
        if let Some(kind) = symbol.kind() {
            let kind = &sources.file(kind.file).text()[kind.range];
            return written.map_or_else(
                || symbol.name.replacen('@', " ", 1),
                |name| format!("{kind} {name}"),
            );
        }
        let name = written.unwrap_or(&symbol.name);
        match symbol.role {
            Role::StaticFunction => format!("static fn {name}"),
            Role::Kind => format!("defkind {name}"),
            Role::Property if symbol.repeated() => format!("property repeated {name}"),
            Role::Property => format!("property {name}"),
            Role::Function | Role::Method | Role::ImportedName => format!("fn {name}"),
            _ => format!("{name}: "),
        }
    });
    if !signature.type_params.is_empty() {
        label.push('<');
        for (index, param) in signature.type_params.iter().enumerate() {
            if index > 0 {
                label.push_str(", ");
            }
            label.push_str(param);
        }
        label.push('>');
    }
    label.push('(');
    let mut parameters = Vec::with_capacity(signature.params.len());
    for (index, param) in signature.params.iter().enumerate() {
        if index > 0 {
            label.push_str(", ");
        }
        let start = label.len();
        if param.escaping {
            label.push_str("escaping ");
        }
        if param.rest {
            label.push_str("...");
        }
        if let Some(name) = &param.name {
            label.push_str(&gcsl2_syntax::name::display(name));
            if !param.ty.full.is_empty() {
                label.push_str(": ");
            }
        }
        label.push_str(&param.ty.full);
        if param.has_default {
            label.push_str(" = ");
            label.push_str(param.default.as_deref().unwrap_or("…"));
        }
        parameters.push(ParameterInformation {
            label: ParameterLabel::Simple(label[start..].to_owned()),
            documentation: None,
        });
    }
    label.push(')');
    if head.is_some_and(|(symbol, _)| symbol.role == Role::Property) {
        return (label, parameters);
    }
    if !signature.result.full.is_empty() {
        label.push_str(if signature.ordered { " -> " } else { ": " });
        label.push_str(&signature.result.full);
    }
    if let Some(throws) = &signature.throws {
        let _ = write!(label, " throws {}", throws.errors);
        for param in &throws.params {
            let _ = write!(label, " | {param}");
        }
    }
    (label, parameters)
}

const TOKEN_TYPES: [SemanticTokenType; 11] = [
    SemanticTokenType::VARIABLE,
    SemanticTokenType::PROPERTY,
    SemanticTokenType::PARAMETER,
    SemanticTokenType::FUNCTION,
    SemanticTokenType::METHOD,
    SemanticTokenType::TYPE,
    SemanticTokenType::TYPE_PARAMETER,
    SemanticTokenType::ENUM,
    SemanticTokenType::ENUM_MEMBER,
    SemanticTokenType::NAMESPACE,
    SemanticTokenType::INTERFACE,
];

fn token_type(role: Role) -> u32 {
    match role {
        Role::Local | Role::ImportedName | Role::Property => 0,
        Role::Field | Role::StaticValue => 1,
        Role::Parameter => 2,
        Role::Function | Role::StaticFunction => 3,
        Role::Method => 4,
        Role::Type | Role::Kind | Role::BuiltIn => 5,
        Role::TypeParameter => 6,
        Role::Enum => 7,
        Role::EnumMember => 8,
        Role::ImportedModule | Role::Directory => 9,
        Role::Trait => 10,
    }
}

pub(crate) fn token_options() -> SemanticTokensOptions {
    SemanticTokensOptions {
        work_done_progress_options: Default::default(),
        legend: SemanticTokensLegend {
            token_types: TOKEN_TYPES.to_vec(),
            token_modifiers: vec![
                SemanticTokenModifier::DECLARATION,
                SemanticTokenModifier::DEFAULT_LIBRARY,
                SemanticTokenModifier::MODIFICATION,
                SemanticTokenModifier::STATIC,
            ],
        },
        range: None,
        full: Some(SemanticTokensFullOptions::Bool(true)),
    }
}
