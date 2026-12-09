//! Quick fixes from the latest checker result.

use gcsl2::Files;
use lsp_types::{
    CodeAction, CodeActionKind, CodeActionOrCommand, CodeActionParams, DocumentChanges, OneOf,
    OptionalVersionedTextDocumentIdentifier, Position, Range, TextDocumentEdit, WorkspaceEdit,
};

use crate::analysis::{Documents, Fix, Reports};

pub(crate) fn quick_fixes(
    reports: &Reports,
    documents: &Documents,
    disk: &dyn Files,
    versioned_edits: bool,
    params: CodeActionParams,
) -> Vec<CodeActionOrCommand> {
    if params.context.only.is_some_and(|kinds| {
        !kinds
            .iter()
            .any(|kind| kind.as_str().is_empty() || *kind == CodeActionKind::QUICKFIX)
    }) {
        return Vec::new();
    }

    let mut actions = Vec::new();
    for report in reports
        .get(params.text_document.uri.as_str())
        .into_iter()
        .flatten()
    {
        if !intersects(params.range, report.diagnostic.range) {
            continue;
        }
        for fix in &report.fixes {
            let Some(edit) = workspace_edit(fix, documents, disk, versioned_edits) else {
                continue;
            };
            actions.push(CodeActionOrCommand::CodeAction(CodeAction {
                title: fix.title.clone(),
                kind: Some(CodeActionKind::QUICKFIX),
                diagnostics: Some(vec![report.diagnostic.clone()]),
                edit: Some(edit),
                is_preferred: Some(fix.preferred),
                ..Default::default()
            }));
        }
    }
    actions
}

fn intersects(a: Range, b: Range) -> bool {
    fn key(position: Position) -> (u32, u32) {
        (position.line, position.character)
    }
    let (a_start, a_end) = (key(a.start), key(a.end));
    let (b_start, b_end) = (key(b.start), key(b.end));
    if a_start == a_end || b_start == b_end {
        a_start <= b_end && b_start <= a_end
    } else {
        a_start < b_end && b_start < a_end
    }
}

fn workspace_edit(
    fix: &Fix,
    documents: &Documents,
    disk: &dyn Files,
    versioned: bool,
) -> Option<WorkspaceEdit> {
    let mut versions = Vec::with_capacity(fix.files.len());
    for file in &fix.files {
        match documents.get(&file.path) {
            Some(document) if document.text == file.text => versions.push(Some(document.version)),
            None if disk
                .read_file(&file.path)
                .is_ok_and(|text| text == file.text.as_ref()) =>
            {
                versions.push(None);
            }
            _ => return None,
        }
    }

    if versioned {
        Some(WorkspaceEdit {
            document_changes: Some(DocumentChanges::Edits(
                fix.files
                    .iter()
                    .zip(versions)
                    .map(|(file, version)| TextDocumentEdit {
                        text_document: OptionalVersionedTextDocumentIdentifier {
                            uri: file.uri.clone(),
                            version,
                        },
                        edits: file.edits.iter().cloned().map(OneOf::Left).collect(),
                    })
                    .collect(),
            )),
            ..Default::default()
        })
    } else {
        Some(WorkspaceEdit {
            changes: Some(
                fix.files
                    .iter()
                    .map(|file| (file.uri.clone(), file.edits.clone()))
                    .collect(),
            ),
            ..Default::default()
        })
    }
}
