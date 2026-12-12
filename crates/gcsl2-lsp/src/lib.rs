//! The GCSL 2 language server. Document synchronization and diagnostics
//! use standard LSP messages.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{after, bounded, never, select_biased};
use gcsl2::Files;
use lsp_server::{Connection, ErrorCode, Message, Notification, Request, Response};
use lsp_types::request::{
    CodeActionRequest, DocumentSymbolRequest, FoldingRangeRequest, Request as LspRequest,
    SelectionRangeRequest, WorkspaceSymbolRequest,
};
use lsp_types::{
    CodeActionKind, CodeActionOptions, CodeActionProviderCapability, CompletionOptions,
    DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidChangeWorkspaceFoldersParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    FoldingRangeClientCapabilities, HoverProviderCapability, InitializeParams, MarkupKind, OneOf,
    PositionEncodingKind, PublishDiagnosticsParams, ServerCapabilities, SignatureHelpOptions,
    TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncOptions, Uri,
    WorkspaceFoldersServerCapabilities, WorkspaceServerCapabilities,
};
use serde_json::json;

mod actions;
mod analysis;
mod jobs;
mod search;
mod semantic;
mod source;
mod syntax;
#[cfg(test)]
mod tests;

use analysis::{Document, Documents, Job, Reports};
use source::{Encoding, file_path};

type Failure = Box<dyn Error + Send + Sync>;

// A malformed, half-written buffer must not bring down the connection if
// the parser or checker panics while recovering from it.
fn protect<T>(work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work)).ok()
}

/// Serve LSP over standard input and output, reading saved files and finding
/// local libraries through `disk`.
///
/// # Errors
///
/// If the transport or initialization fails, or a client exits without
/// shutting the server down first.
pub fn serve(disk: Arc<dyn Files>) -> Result<(), Failure> {
    let (connection, threads) = Connection::stdio();
    let result = serve_connection(&connection, disk);
    drop(connection);
    result?;
    threads.join()?;
    Ok(())
}

fn serve_connection(connection: &Connection, disk: Arc<dyn Files>) -> Result<(), Failure> {
    let (id, params) = connection.initialize_start()?;
    let params: InitializeParams = serde_json::from_value(params)?;
    let enabled = |key: &str| {
        params
            .initialization_options
            .as_ref()
            .and_then(|options| options.get(key))
            .and_then(serde_json::Value::as_bool)
            == Some(true)
    };
    let encoding = if params
        .capabilities
        .general
        .and_then(|general| general.position_encodings)
        .is_some_and(|encodings| encodings.contains(&PositionEncodingKind::UTF8))
    {
        Encoding::Utf8
    } else {
        Encoding::Utf16
    };
    let text = params.capabilities.text_document.unwrap_or_default();
    let workspace = params.capabilities.workspace.unwrap_or_default();
    let hover_markdown = text
        .hover
        .and_then(|hover| hover.content_format)
        .is_some_and(|formats| formats.contains(&MarkupKind::Markdown));
    let completion_snippets = text
        .completion
        .and_then(|completion| completion.completion_item)
        .and_then(|item| item.snippet_support)
        .unwrap_or(false);
    let semantic_tokens = text.semantic_tokens.is_some();
    let hierarchical_symbols = text
        .document_symbol
        .and_then(|symbols| symbols.hierarchical_document_symbol_support)
        .unwrap_or(false);
    let folding = text.folding_range.unwrap_or_default();
    let literal_actions = text
        .code_action
        .is_some_and(|actions| actions.code_action_literal_support.is_some());
    let versioned_edits = workspace
        .workspace_edit
        .and_then(|edit| edit.document_changes)
        .unwrap_or(false);
    let related_information = text
        .publish_diagnostics
        .and_then(|diagnostics| diagnostics.related_information)
        .unwrap_or(false);
    let watch_files = workspace
        .did_change_watched_files
        .and_then(|files| files.dynamic_registration)
        .unwrap_or(false);
    let capabilities = ServerCapabilities {
        position_encoding: Some(encoding.kind()),
        experimental: Some(json!({"gcsl2": {"explainEvaluation": true}})),
        hover_provider: Some(HoverProviderCapability::Simple(true)),
        completion_provider: Some(CompletionOptions {
            trigger_characters: Some(vec![
                ".".into(),
                ":".into(),
                "/".into(),
                "\"".into(),
                "[".into(),
                "@".into(),
            ]),
            ..Default::default()
        }),
        signature_help_provider: Some(SignatureHelpOptions {
            trigger_characters: Some(vec!["(".into(), ",".into()]),
            retrigger_characters: Some(vec![")".into(), "=".into()]),
            work_done_progress_options: Default::default(),
        }),
        declaration_provider: Some(lsp_types::DeclarationCapability::Simple(true)),
        definition_provider: Some(OneOf::Left(true)),
        type_definition_provider: Some(true.into()),
        implementation_provider: Some(true.into()),
        document_highlight_provider: Some(OneOf::Left(true)),
        inlay_hint_provider: Some(OneOf::Left(true)),
        semantic_tokens_provider: semantic_tokens.then(|| semantic::token_options().into()),
        document_symbol_provider: Some(OneOf::Left(true)),
        workspace_symbol_provider: Some(OneOf::Left(true)),
        folding_range_provider: Some(true.into()),
        selection_range_provider: Some(true.into()),
        code_action_provider: literal_actions.then(|| {
            CodeActionProviderCapability::Options(CodeActionOptions {
                code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
                ..Default::default()
            })
        }),
        text_document_sync: Some(TextDocumentSyncCapability::Options(
            TextDocumentSyncOptions {
                open_close: Some(true),
                change: Some(TextDocumentSyncKind::INCREMENTAL),
                save: Some(lsp_types::TextDocumentSyncSaveOptions::Supported(true)),
                ..Default::default()
            },
        )),
        workspace: Some(WorkspaceServerCapabilities {
            workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                supported: Some(true),
                change_notifications: Some(OneOf::Left(true)),
            }),
            ..Default::default()
        }),
        ..Default::default()
    };
    connection.initialize_finish(
        id,
        json!({"capabilities": capabilities, "serverInfo": {"name": "gcsl2"}}),
    )?;
    if watch_files {
        let request = Request::new(
            watch_request_id(),
            "client/registerCapability".into(),
            json!({"registrations": [{
                "id": "gcsl2-files",
                "method": "workspace/didChangeWatchedFiles",
                "registerOptions": {"watchers": [{"globPattern": "**/*.{gcsl,gcsls}"}]}
            }]}),
        );
        connection.sender.send(request.into())?;
    }

    let mut server = Server {
        connection,
        encoding,
        hierarchical_symbols,
        folding,
        versioned_edits,
        documents: Documents::default(),
        paths: BTreeSet::new(),
        folders: params
            .workspace_folders
            .into_iter()
            .flatten()
            .filter_map(|folder| file_path(&folder.uri))
            .collect(),
        retire_on_close: BTreeSet::new(),
        published_versions: BTreeMap::new(),
        reports: Reports::new(),
        checked_revision: None,
        revision: 0,
        current: Arc::new(()),
        disk_revision: 0,
        index_revision: 0,
        check_at: None,
    };
    server.run(
        disk,
        related_information,
        semantic::ClientOptions {
            hover_markdown,
            completion_snippets,
            evaluation_hover: enabled("evaluationHover"),
            evaluation_hints: enabled("evaluationHints"),
        },
    )
}

const EDIT_PAUSE: Duration = Duration::from_millis(100);

fn watch_request_id() -> lsp_server::RequestId {
    "gcsl2-watch".to_owned().into()
}

struct Server<'a> {
    connection: &'a Connection,
    encoding: Encoding,
    hierarchical_symbols: bool,
    folding: FoldingRangeClientCapabilities,
    versioned_edits: bool,
    documents: Documents,
    // Files whose programs we started checking. A module's diagnostics can
    // still apply after its document is closed.
    paths: BTreeSet<PathBuf>,
    folders: BTreeSet<PathBuf>,
    // A removed folder can still have live buffers. Keep checking their
    // overlays until they close, then stop following their saved copies.
    retire_on_close: BTreeSet<PathBuf>,
    // The reports already hold the published diagnostics for quick fixes.
    // A version change alone also requires a fresh publication.
    published_versions: BTreeMap<String, Option<i32>>,
    reports: Reports,
    checked_revision: Option<u64>,
    revision: u64,
    current: Arc<()>,
    disk_revision: u64,
    // Revision of the last change other than editing existing documents.
    index_revision: u64,
    check_at: Option<Instant>,
}

impl Server<'_> {
    fn run(
        &mut self,
        disk: Arc<dyn Files>,
        related_information: bool,
        semantic_options: semantic::ClientOptions,
    ) -> Result<(), Failure> {
        let (jobs, pending) = bounded::<(Job, Option<Arc<analysis::Snapshot>>)>(1);
        let (completed, replies) = bounded(1);
        let encoding = self.encoding;
        let checker_disk = disk.clone();
        let mut search = search::Search::new(disk.clone(), encoding)?;
        let mut semantic_worker =
            semantic::worker::Worker::new(disk.clone(), encoding, semantic_options)?;
        let watch_id = watch_request_id();
        std::thread::Builder::new()
            .name("gcsl2-check".into())
            .spawn(move || {
                for (job, analyzed) in pending {
                    let revision = job.revision;
                    let checked = protect(|| {
                        analysis::check(
                            checker_disk.clone(),
                            job,
                            analyzed,
                            encoding,
                            related_information,
                        )
                    });
                    if completed.send((revision, checked)).is_err() {
                        break;
                    }
                }
            })?;

        let mut busy = false;
        loop {
            // A semantic request that arrives during the edit pause
            // computes diagnostics too. Let it finish before starting
            // check-only work on the other programs.
            let analyzed = self
                .check_at
                .and_then(|_| semantic_worker.snapshot(self.revision, search.watching));
            let wait = analyzed.is_none() && semantic_worker.analyzing(self.revision);
            let timer = match (busy || wait, self.check_at) {
                (false, Some(at)) => after(at.saturating_duration_since(Instant::now())),
                _ => never(),
            };
            // Give edits already waiting in the input channel precedence
            // over publishing results or starting the next check.
            select_biased! {
                recv(self.connection.receiver) -> message => match message? {
                    Message::Request(request) => {
                        if self.connection.handle_shutdown(&request)? {
                            return Ok(());
                        }
                        let response = if request.method == WorkspaceSymbolRequest::METHOD {
                            search.request(request, self.revision)
                        } else if semantic::supports(&request.method) {
                            match semantic::Query::parse(request) {
                                Ok(query) => {
                                    semantic_worker.request(query, self.revision);
                                    None
                                }
                                Err(response) => Some(response),
                            }
                        } else {
                            let id = request.id.clone();
                            Some(protect(|| self.request(request, disk.as_ref())).unwrap_or_else(|| {
                                Response::new_err(id, ErrorCode::InternalError as i32, "Editor request failed".into())
                            }))
                        };
                        if let Some(response) = response {
                            self.connection.sender.send(response.into())?;
                        }
                    }
                    Message::Notification(notification) => {
                        if notification.method == "exit" {
                            return Err("client exited without shutting down".into());
                        }
                        if notification.method == "$/cancelRequest" {
                            if let Some(id) = notification.params.get("id")
                                && let Ok(id) = serde_json::from_value::<lsp_server::RequestId>(id.clone())
                                && let Some(response) = semantic_worker.cancel(&id).or_else(|| search.cancel(id))
                            {
                                self.connection.sender.send(response.into())?;
                            }
                        } else if let Err(error) = self.notification(notification) {
                            eprintln!("gcsl2 lsp: {error}");
                        }
                    }
                    Message::Response(response) if response.id == watch_id => {
                        let watching = response.response_result.is_ok();
                        // A disk edit between our first read and the client
                        // installing its watcher may never be reported.
                        if watching && !search.watching && !self.paths.is_empty() {
                            self.schedule();
                            self.disk_revision = self.revision;
                        }
                        search.watching = watching;
                    }
                    Message::Response(_) => {}
                },
                recv(replies) -> result => {
                    busy = false;
                    let (revision, reports) = result?;
                    if revision == self.revision && let Some(reports) = reports {
                        self.publish(reports)?;
                        self.checked_revision = Some(revision);
                    }
                }
                recv(timer) -> _ => {
                    busy = true;
                    self.check_at = None;
                    jobs.send((Job {
                        revision: self.revision,
                        paths: self.paths.clone(),
                        documents: self.documents.clone(),
                        current: Arc::downgrade(&self.current),
                    }, analyzed)).map_err(|_| "checker stopped")?;
                }
                recv(search.completed) -> result => {
                    search.finish(result?, self.revision, self.connection)?;
                }
                recv(semantic_worker.completed) -> result => {
                    semantic_worker.finish(result?, self.revision, self.connection)?;
                }
            }
            search.start(
                self.revision,
                self.index_revision,
                &self.paths,
                &self.documents,
                &self.current,
            )?;
            semantic_worker.start(
                self.connection,
                self.revision,
                &self.documents,
                search.watching,
                self.disk_revision,
                &self.current,
            )?;
        }
    }

    fn request(&self, request: Request, disk: &dyn Files) -> Response {
        let document = |uri: &Uri| file_path(uri).and_then(|path| self.documents.get(&path));
        match request.method.as_str() {
            DocumentSymbolRequest::METHOD => respond::<DocumentSymbolRequest>(request, |params| {
                Ok(document(&params.text_document.uri)
                    .map(|open| syntax::symbols(open, self.encoding, self.hierarchical_symbols)))
            }),
            FoldingRangeRequest::METHOD => respond::<FoldingRangeRequest>(request, |params| {
                Ok(document(&params.text_document.uri)
                    .map(|open| syntax::folds(open, self.encoding, &self.folding)))
            }),
            SelectionRangeRequest::METHOD => respond::<SelectionRangeRequest>(request, |params| {
                let Some(open) = document(&params.text_document.uri) else {
                    return Ok(None);
                };
                syntax::selections(open, self.encoding, &params.positions)
                    .map(Some)
                    .ok_or("selection falls outside the open text")
            }),
            CodeActionRequest::METHOD => respond::<CodeActionRequest>(request, |params| {
                let fixes = if self.checked_revision == Some(self.revision) {
                    actions::quick_fixes(
                        &self.reports,
                        &self.documents,
                        disk,
                        self.versioned_edits,
                        params,
                    )
                } else {
                    Vec::new()
                };
                Ok(Some(fixes))
            }),
            _ => Response::new_err(
                request.id,
                ErrorCode::MethodNotFound as i32,
                format!("Unsupported request {}", request.method),
            ),
        }
    }

    fn notification(&mut self, notification: Notification) -> Result<(), Failure> {
        let params = notification.params;
        match notification.method.as_str() {
            "textDocument/didOpen" => {
                let opened: DidOpenTextDocumentParams = serde_json::from_value(params)?;
                let opened = opened.text_document;
                if let Some(path) = file_path(&opened.uri).filter(|path| is_gcsl_file(path)) {
                    self.paths.insert(path.clone());
                    Arc::make_mut(&mut self.documents)
                        .insert(path, Document::new(opened.uri, opened.text, opened.version));
                    self.schedule();
                }
            }
            "textDocument/didChange" => {
                let change: DidChangeTextDocumentParams = serde_json::from_value(params)?;
                let document = change.text_document;
                if let Some(path) = file_path(&document.uri)
                    && let Some(open) = self.documents.get(&path)
                    && document.version > open.version
                {
                    let updated = open
                        .changed(document.version, change.content_changes, self.encoding)
                        .ok_or("document change falls outside the open text")?;
                    Arc::make_mut(&mut self.documents).insert(path, updated);
                    self.schedule_edit();
                }
            }
            "textDocument/didClose" => {
                let close: DidCloseTextDocumentParams = serde_json::from_value(params)?;
                if let Some(path) = file_path(&close.text_document.uri)
                    && self.documents.contains_key(&path)
                {
                    Arc::make_mut(&mut self.documents).remove(&path);
                    if self.retire_on_close.remove(&path) {
                        self.paths.remove(&path);
                    }
                    self.schedule();
                }
            }
            "textDocument/didSave" => {
                let save: DidSaveTextDocumentParams = serde_json::from_value(params)?;
                if file_path(&save.text_document.uri).is_some_and(|path| self.paths.contains(&path))
                {
                    self.schedule();
                    self.disk_revision = self.revision;
                }
            }
            "workspace/didChangeWatchedFiles" => {
                let changes: DidChangeWatchedFilesParams = serde_json::from_value(params)?;
                if !self.paths.is_empty()
                    && changes
                        .changes
                        .iter()
                        .any(|change| file_path(&change.uri).is_some())
                {
                    self.schedule();
                    self.disk_revision = self.revision;
                }
            }
            "workspace/didChangeWorkspaceFolders" => {
                let change: DidChangeWorkspaceFoldersParams = serde_json::from_value(params)?;
                let removed: Vec<_> = change
                    .event
                    .removed
                    .iter()
                    .filter_map(|folder| file_path(&folder.uri))
                    .collect();
                for folder in &removed {
                    self.folders.remove(folder);
                }
                self.folders.extend(
                    change
                        .event
                        .added
                        .iter()
                        .filter_map(|folder| file_path(&folder.uri)),
                );
                let before = self.paths.len();
                self.paths.retain(|path| {
                    // Re-adding the folder, or keeping an overlapping
                    // workspace, keeps this program in the session.
                    if self.folders.iter().any(|folder| path.starts_with(folder)) {
                        self.retire_on_close.remove(path);
                    } else if removed.iter().any(|folder| path.starts_with(folder)) {
                        if !self.documents.contains_key(path) {
                            return false;
                        }
                        self.retire_on_close.insert(path.clone());
                    }
                    true
                });
                if self.paths.len() != before {
                    self.schedule();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn schedule(&mut self) {
        self.schedule_edit();
        self.index_revision = self.revision;
    }

    fn schedule_edit(&mut self) {
        self.revision += 1;
        self.current = Arc::new(());
        self.check_at = Some(Instant::now() + EDIT_PAUSE);
    }

    fn publish(&mut self, reports: Reports) -> Result<(), Failure> {
        let mut next = BTreeMap::new();
        let keys: BTreeSet<_> = self
            .published_versions
            .keys()
            .chain(reports.keys())
            .collect();
        for key in keys {
            let uri: Uri = key.parse()?;
            let version = file_path(&uri)
                .and_then(|path| self.documents.get(&path))
                .map(|document| document.version);
            let current = reports.get(key).map_or(&[][..], Vec::as_slice);
            let previous = self.reports.get(key).map_or(&[][..], Vec::as_slice);
            let diagnostics = current.iter().map(|report| &report.diagnostic);
            if self.published_versions.get(key) != Some(&version)
                || !diagnostics
                    .clone()
                    .eq(previous.iter().map(|report| &report.diagnostic))
            {
                let notification = Notification::new(
                    "textDocument/publishDiagnostics".into(),
                    PublishDiagnosticsParams::new(uri, diagnostics.cloned().collect(), version),
                );
                self.connection.sender.send(notification.into())?;
            }
            if !current.is_empty() {
                next.insert(key.clone(), version);
            }
        }
        self.published_versions = next;
        self.reports = reports;
        Ok(())
    }
}

fn respond<R: LspRequest>(
    request: Request,
    handler: impl FnOnce(R::Params) -> Result<R::Result, &'static str>,
) -> Response {
    let result = serde_json::from_value(request.params)
        .map_err(|error| error.to_string())
        .and_then(|params| handler(params).map_err(str::to_owned));
    match result {
        Ok(value) => Response::new_ok(request.id, value),
        Err(error) => Response::new_err(request.id, ErrorCode::InvalidParams as i32, error),
    }
}

fn is_gcsl_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "gcsl" || extension == "gcsls")
}
