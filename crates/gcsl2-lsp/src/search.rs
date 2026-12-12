//! On-demand symbol indexing of the programs opened in this LSP session.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender, bounded};
use gcsl2::{Files, Sequential, Target};
use lsp_server::{Connection, ErrorCode, Request, RequestId, Response};
use lsp_types::{SymbolInformation, WorkspaceSymbolParams};

use crate::analysis::{Document, Documents, Job, session};
use crate::source::{Encoding, file_uri};
use crate::{Failure, protect, syntax};

const MAX_RESULTS: usize = 200;

struct Entry {
    name: String,
    symbol: SymbolInformation,
}

// Keep each open document in its original position, even when it has
// no declarations. Consecutive disk files share a single list.
struct Part {
    open: Option<(PathBuf, i32)>,
    entries: Vec<Entry>,
}

#[derive(Default)]
struct Index {
    parts: Vec<Part>,
}

fn entries(symbols: Vec<SymbolInformation>) -> impl Iterator<Item = Entry> {
    symbols.into_iter().map(|symbol| Entry {
        name: symbol.name.to_lowercase(),
        symbol,
    })
}

impl Index {
    fn push(&mut self, path: &Path, open: Option<&Document>, symbols: Vec<SymbolInformation>) {
        if open.is_none()
            && let Some(previous) = self.parts.last_mut()
            && previous.open.is_none()
        {
            previous.entries.extend(entries(symbols));
        } else {
            self.parts.push(Part {
                open: open.map(|document| (path.to_owned(), document.version)),
                entries: entries(symbols).collect(),
            });
        }
    }

    /// A document edit cannot change which paths belong to a module.
    /// Workspace symbols depend only on the syntax of their own file.
    fn refresh(&mut self, job: &Job, encoding: Encoding) {
        for part in &mut self.parts {
            let Some((path, version)) = &mut part.open else {
                continue;
            };
            if job.current.strong_count() == 0 {
                break;
            }
            let document = &job.documents[path.as_path()];
            if *version != document.version {
                part.entries = entries(syntax::workspace_symbols(
                    &document.syntax(),
                    &document.text,
                    &document.uri,
                    encoding,
                ))
                .collect();
                *version = document.version;
            }
        }
    }
}

pub(crate) struct Completed {
    revision: u64,
    index: Option<Index>,
}

pub(crate) struct Search {
    jobs: Sender<(Job, Option<Index>)>,
    pub(crate) completed: Receiver<Completed>,
    pending: BTreeMap<RequestId, String>,
    busy: bool,
    index: Option<Completed>,
    pub(crate) watching: bool,
}

impl Search {
    pub(crate) fn new(disk: Arc<dyn Files>, encoding: Encoding) -> Result<Self, Failure> {
        let (jobs, work) = bounded::<(Job, Option<Index>)>(1);
        let (answers, completed) = bounded(1);
        std::thread::Builder::new()
            .name("gcsl2-symbols".into())
            .spawn(move || {
                for (job, previous) in work {
                    let result = Completed {
                        revision: job.revision,
                        index: protect(|| match previous {
                            Some(mut index) => {
                                index.refresh(&job, encoding);
                                index
                            }
                            None => collect(disk.clone(), job, encoding),
                        }),
                    };
                    if answers.send(result).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            jobs,
            completed,
            pending: BTreeMap::new(),
            busy: false,
            index: None,
            watching: false,
        })
    }

    pub(crate) fn request(&mut self, request: Request, revision: u64) -> Option<Response> {
        let Request { id, params, .. } = request;
        let params: WorkspaceSymbolParams = match serde_json::from_value(params) {
            Ok(params) => params,
            Err(err) => {
                return Some(Response::new_err(
                    id,
                    ErrorCode::InvalidParams as i32,
                    err.to_string(),
                ));
            }
        };
        if let Some(result) = &self.index
            && result.revision == revision
            && let Some(index) = &result.index
        {
            return Some(answer(id, index, &params.query));
        }
        self.pending.insert(id, params.query);
        None
    }

    pub(crate) fn cancel(&mut self, id: RequestId) -> Option<Response> {
        self.pending.remove(&id).map(|_| {
            Response::new_err(
                id,
                ErrorCode::RequestCanceled as i32,
                "Symbol search cancelled".into(),
            )
        })
    }

    pub(crate) fn start(
        &mut self,
        revision: u64,
        index_revision: u64,
        paths: &BTreeSet<PathBuf>,
        documents: &Documents,
        current: &Arc<()>,
    ) -> Result<(), Failure> {
        // After the last workspace leaves there may never be another
        // search to replace this index.
        if paths.is_empty()
            && self
                .index
                .as_ref()
                .is_some_and(|old| old.revision != revision)
        {
            self.index = None;
        }
        if !self.busy && !self.pending.is_empty() {
            // Only watched programs retain an index. Opening, closing,
            // saving and changes on disk all advance index_revision.
            let previous = self
                .index
                .take()
                .filter(|old| self.watching && old.revision >= index_revision)
                .and_then(|old| old.index);
            self.jobs
                .send((
                    Job {
                        revision,
                        paths: paths.clone(),
                        documents: documents.clone(),
                        current: Arc::downgrade(current),
                    },
                    previous,
                ))
                .map_err(|_| "symbol index stopped")?;
            self.busy = true;
        }
        Ok(())
    }

    pub(crate) fn finish(
        &mut self,
        result: Completed,
        revision: u64,
        connection: &Connection,
    ) -> Result<(), Failure> {
        self.busy = false;
        if result.revision != revision {
            return Ok(());
        }
        for (id, query) in std::mem::take(&mut self.pending) {
            let response = match &result.index {
                Some(index) => answer(id, index, &query),
                None => Response::new_err(
                    id,
                    ErrorCode::InternalError as i32,
                    "Symbol indexing failed".into(),
                ),
            };
            connection.sender.send(response.into())?;
        }
        // Clients that don't watch disk changes rebuild on the next query.
        self.index = (self.watching && result.index.is_some()).then_some(result);
        Ok(())
    }
}

fn collect(disk: Arc<dyn Files>, job: Job, encoding: Encoding) -> Index {
    let mut session = session(disk.clone(), &job.documents);
    let mut modules = BTreeSet::new();
    let mut index = Index::default();
    for path in job.paths {
        if job.current.strong_count() == 0 {
            break;
        }
        match session.classify(&path) {
            Ok(Target::Member { top, .. }) => {
                if !modules.insert(top.clone()) {
                    continue;
                }
                let Ok(module) = session.parse_module(&Sequential, &top) else {
                    continue;
                };
                let sources = session.sources();
                for file in module.files {
                    if job.current.strong_count() == 0 {
                        break;
                    }
                    let open = job.documents.get(&file.path);
                    let Some(uri) = open
                        .map(|open| open.uri.clone())
                        .or_else(|| file_uri(&file.path))
                    else {
                        continue;
                    };
                    index.push(
                        &file.path,
                        open,
                        syntax::workspace_symbols(
                            &file.parse.syntax(),
                            sources.file(file.file).text(),
                            &uri,
                            encoding,
                        ),
                    );
                }
            }
            Ok(Target::Alone { .. }) => {
                if let Some(open) = job.documents.get(&path) {
                    index.push(
                        &path,
                        Some(open),
                        syntax::workspace_symbols(&open.syntax(), &open.text, &open.uri, encoding),
                    );
                } else if let (Some(uri), Ok(text)) = (file_uri(&path), disk.read_file(&path)) {
                    let file = Document::new(uri, text, 0);
                    index.push(
                        &path,
                        None,
                        syntax::workspace_symbols(&file.syntax(), &file.text, &file.uri, encoding),
                    );
                }
            }
            Err(_) => {}
        }
    }
    index
}

fn answer(id: RequestId, index: &Index, query: &str) -> Response {
    let query = query.trim().to_lowercase();
    let mut matches = [Vec::new(), Vec::new(), Vec::new()];
    for entry in index.parts.iter().flat_map(|part| &part.entries) {
        let rank = if entry.name == query {
            0
        } else if entry.name.starts_with(&query) {
            1
        } else if entry.name.contains(&query) {
            2
        } else {
            continue;
        };
        if matches[rank].len() < MAX_RESULTS {
            matches[rank].push(&entry.symbol);
        }
    }
    let symbols: Vec<_> = matches.into_iter().flatten().take(MAX_RESULTS).collect();
    Response::new_ok(id, symbols)
}
