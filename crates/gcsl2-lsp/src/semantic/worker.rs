//! Analyze a program on demand and reuse its facts for the current edits.

use std::collections::VecDeque;
use std::io;
use std::path::Path;
use std::sync::{Arc, Weak};
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender, bounded};
use gcsl2::{Files, Session};
use lsp_server::{Connection, ErrorCode, RequestId, Response};

use crate::analysis::{Documents, Program, Snapshot, session};
use crate::source::{Encoding, file_path, file_uri};
use crate::{Failure, protect};

use super::{ClientOptions, Query};

struct Queued {
    query: Query,
    revision: u64,
}

struct Job {
    request: Queued,
    documents: Documents,
    watching: bool,
    disk_revision: u64,
    current: Weak<()>,
    wanted: Weak<()>,
}

pub(crate) struct Completed {
    response: Response,
    revision: u64,
    snapshot: Weak<Snapshot>,
}

pub(crate) struct Worker {
    // None releases the worker's program without starting an analysis.
    jobs: Sender<Option<Job>>,
    pub(crate) completed: Receiver<Completed>,
    pending: VecDeque<Queued>,
    active: Option<Active>,
    latest: Weak<Snapshot>,
}

enum Active {
    Request {
        id: RequestId,
        revision: u64,
        _wanted: Arc<()>,
    },
    // The request still occupies the worker until the checker returns.
    Cancelled,
}

impl Worker {
    pub(crate) fn new(
        disk: Arc<dyn Files>,
        encoding: Encoding,
        client_options: ClientOptions,
    ) -> Result<Self, Failure> {
        let (jobs, work) = bounded::<Option<Job>>(1);
        let (answers, completed) = bounded(1);
        std::thread::Builder::new()
            .name("gcsl2-analysis".into())
            .spawn(move || {
                let mut cached = None;
                for job in work {
                    let Some(job) = job else {
                        cached = None;
                        continue;
                    };
                    let revision = job.request.revision;
                    let id = job.request.query.id.clone();
                    let response = match protect(|| {
                        run(&mut cached, disk.clone(), job, encoding, client_options)
                    }) {
                        Some(response) => response,
                        None => {
                            cached = None;
                            Response::new_err(
                                id,
                                ErrorCode::InternalError as i32,
                                "Program analysis failed".into(),
                            )
                        }
                    };
                    let snapshot = cached
                        .as_ref()
                        .map(|state| Arc::downgrade(&state.snapshot))
                        .unwrap_or_default();
                    if answers
                        .send(Completed {
                            response,
                            revision,
                            snapshot,
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            jobs,
            completed,
            pending: VecDeque::new(),
            active: None,
            latest: Weak::new(),
        })
    }

    pub(crate) fn request(&mut self, query: Query, revision: u64) {
        self.pending.push_back(Queued { query, revision });
    }

    pub(crate) fn cancel(&mut self, id: &RequestId) -> Option<Response> {
        if matches!(&self.active, Some(Active::Request { id: active, .. }) if active == id) {
            self.active = Some(Active::Cancelled);
        } else {
            let index = self
                .pending
                .iter()
                .position(|queued| &queued.query.id == id)?;
            self.pending.remove(index);
        }
        Some(Response::new_err(
            id.clone(),
            ErrorCode::RequestCanceled as i32,
            "Analysis request cancelled".into(),
        ))
    }

    pub(crate) fn start(
        &mut self,
        connection: &Connection,
        revision: u64,
        documents: &Documents,
        watching: bool,
        disk_revision: u64,
        current: &Arc<()>,
    ) -> Result<(), Failure> {
        if self.active.is_some() {
            return Ok(());
        }
        // The last document closed. No request can use its session now.
        // Queue the drop on the owning thread, ahead of any rapid reopen.
        // If analysis was active, start runs again just after finish.
        if documents.is_empty() && self.latest.strong_count() != 0 {
            self.latest = Weak::new();
            self.jobs
                .send(None)
                .map_err(|_| "analysis worker stopped")?;
        }
        while let Some(request) = self.pending.pop_front() {
            if request.revision != revision {
                connection.sender.send(outdated(request.query.id).into())?;
                continue;
            }
            let id = request.query.id.clone();
            let wanted = Arc::new(());
            self.jobs
                .send(Some(Job {
                    request,
                    documents: documents.clone(),
                    watching,
                    disk_revision,
                    current: Arc::downgrade(current),
                    wanted: Arc::downgrade(&wanted),
                }))
                .map_err(|_| "analysis worker stopped")?;
            self.active = Some(Active::Request {
                id,
                revision,
                _wanted: wanted,
            });
            break;
        }
        Ok(())
    }

    pub(crate) fn finish(
        &mut self,
        result: Completed,
        revision: u64,
        connection: &Connection,
    ) -> Result<(), Failure> {
        self.latest = result.snapshot;
        if matches!(self.active.take(), Some(Active::Request { .. })) {
            let response = if result.revision == revision {
                result.response
            } else {
                outdated(result.response.id)
            };
            connection.sender.send(response.into())?;
        }
        Ok(())
    }

    /// A semantic request already checking this revision can supply the
    /// diagnostics. Keep only a weak reference while no check needs it.
    pub(crate) fn snapshot(&self, revision: u64, watching: bool) -> Option<Arc<Snapshot>> {
        self.latest
            .upgrade()
            .filter(|snapshot| snapshot.fresh(revision, watching))
    }

    pub(crate) fn analyzing(&self, revision: u64) -> bool {
        matches!(&self.active, Some(Active::Request { revision: active, .. }) if *active == revision)
    }
}

fn outdated(id: RequestId) -> Response {
    Response::new_err(
        id,
        ErrorCode::ContentModified as i32,
        "Source changed during analysis".into(),
    )
}

/// Retain the engine of just the active program. File display names are
/// fixed when the session first sees each path, so reset on URI changes.
struct State {
    session: Session,
    documents: Documents,
    snapshot: Arc<Snapshot>,
}

impl State {
    fn same_names(&self, documents: &Documents) -> bool {
        if Arc::ptr_eq(&self.documents, documents) {
            return true;
        }
        if self.documents.len() == documents.len() {
            return self
                .documents
                .iter()
                .zip(documents.iter())
                .all(|((a, old), (b, new))| a == b && old.uri.as_str() == new.uri.as_str());
        }
        // Opening or closing an existing member with the same spelling
        // as its disk URI only changes the overlay. Keep the engine and
        // its dependencies. A new source or a different URI spelling
        // still needs a fresh host and source map.
        let known = |path: &Path, uri: &str| {
            self.session.file(path).is_some()
                && file_uri(path).is_some_and(|disk| disk.as_str() == uri)
        };
        self.documents
            .iter()
            .all(|(path, old)| match documents.get(path) {
                Some(new) => old.uri.as_str() == new.uri.as_str(),
                None => known(path, old.uri.as_str()),
            })
            && documents.iter().all(|(path, new)| {
                self.documents.contains_key(path) || known(path, new.uri.as_str())
            })
    }

    fn refresh(&mut self, job: &Job) {
        // With no watcher, or after a disk notification, every disk
        // input can have changed. The empty path covers all roots.
        // Re-reading equal inputs keeps their dependents reusable.
        if !job.watching || job.disk_revision > self.snapshot.revision {
            self.session.disk_changed(Path::new(""));
        }
        if Arc::ptr_eq(&self.documents, &job.documents) {
            return;
        }
        if self.documents.len() != job.documents.len() {
            for path in self.documents.keys() {
                if !job.documents.contains_key(path) {
                    self.session.clear_text(path);
                }
            }
        }
        for (path, updated) in job.documents.iter() {
            if self
                .documents
                .get(path)
                .is_none_or(|old| !Arc::ptr_eq(&updated.text, &old.text))
            {
                self.session.set_text(path, updated.text.clone());
            }
        }
    }

    fn prepare(
        previous: Option<Self>,
        disk: Arc<dyn Files>,
        job: &Job,
        path: &Path,
    ) -> io::Result<Option<Self>> {
        let revision = job.request.revision;
        let (mut engine, program) =
            if let Some(mut state) = previous.filter(|state| state.same_names(&job.documents)) {
                let fresh = state.snapshot.fresh(revision, job.watching);
                if !fresh {
                    state.refresh(job);
                }
                let program = Program::of(&state.session, path)?;
                if program != state.snapshot.program {
                    drop(state);
                    (session(disk, &job.documents), program)
                } else if fresh {
                    return Ok(Some(state));
                } else {
                    (state.session, program)
                }
            } else {
                let engine = session(disk, &job.documents);
                let program = Program::of(&engine, path)?;
                (engine, program)
            };
        if !job.current() {
            return Ok(None);
        }
        let analysis = match &program {
            Program::Module(top) => engine.analyze_module(&crate::jobs::EditorJobs, top),
            Program::File(file) => engine.analyze_file(&crate::jobs::EditorJobs, file),
        }?;
        let snapshot = Arc::new(Snapshot {
            program,
            revision,
            analyzed_at: Instant::now(),
            sources: engine.sources(),
            analysis,
        });
        Ok(Some(Self {
            session: engine,
            documents: job.documents.clone(),
            snapshot,
        }))
    }
}

impl Job {
    fn current(&self) -> bool {
        self.current.strong_count() != 0 && self.wanted.strong_count() != 0
    }
}

fn run(
    cached: &mut Option<State>,
    disk: Arc<dyn Files>,
    job: Job,
    encoding: Encoding,
    client_options: ClientOptions,
) -> Response {
    let query = &job.request.query;
    let Some(path) = file_path(&query.uri).filter(|path| job.documents.contains_key(path)) else {
        return Response::new_ok(query.id.clone(), ());
    };
    if !job.current() {
        return outdated(query.id.clone());
    }
    *cached = match State::prepare(cached.take(), disk, &job, &path) {
        Ok(state) => state,
        Err(error) => return unavailable(job.request.query.id, &error),
    };
    let Some(state) = cached.as_ref().filter(|_| job.current()) else {
        return outdated(job.request.query.id);
    };
    job.request.query.answer(
        &state.snapshot.sources,
        &state.snapshot.analysis,
        state.session.file(&path),
        &state.documents[&path],
        encoding,
        client_options,
    )
}

fn unavailable(id: RequestId, error: &io::Error) -> Response {
    Response::new_err(
        id,
        ErrorCode::RequestFailed as i32,
        format!("Cannot analyze program: {error}"),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use gcsl2::{DirEntry, MemoryHost};
    use lsp_server::Message;

    use super::*;
    use crate::analysis::{self, Document};

    #[test]
    fn closing_the_last_document_releases_its_session_before_a_rapid_reopen() {
        let (server, client) = Connection::memory();
        let mut worker = Worker::new(
            Arc::new(MemoryHost::new()),
            Encoding::Utf16,
            ClientOptions {
                hover_markdown: false,
                completion_snippets: false,
            },
        )
        .unwrap();
        let uri = "file:///m/mod.gcsl";
        let open = |source: &str| -> Documents {
            let document = Document::new(uri.parse().unwrap(), source.to_owned(), 1);
            Arc::new([(Path::new("/m/mod.gcsl").to_owned(), document)].into())
        };
        let current = Arc::new(());
        let hover = |worker: &mut Worker, id: i32, documents: &Documents| {
            let revision = id as u64;
            let query = Query::parse(lsp_server::Request::new(id.into(), "textDocument/hover".to_owned(),
                serde_json::json!({"textDocument":{"uri":uri}, "position":{"line":0,"character":1}}),
            )).unwrap();
            worker.request(query, revision);
            worker
                .start(&server, revision, documents, true, 0, &current)
                .unwrap();
            let result = worker
                .completed
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            worker.finish(result, revision, &server).unwrap();
            let Message::Response(reply) = client.receiver.try_recv().unwrap() else {
                panic!("expected hover")
            };
            reply.response_result.unwrap()
        };
        let first = open("count = 1");
        assert_eq!(
            hover(&mut worker, 1, &first)["contents"]["value"],
            "count: 1"
        );
        let held = Arc::downgrade(&first);
        let snapshot = worker.latest.clone();
        drop(first);
        assert!(held.upgrade().is_some());
        let closed = Documents::default();
        worker
            .start(&server, 2, &closed, true, 0, &current)
            .unwrap();
        // A request for a closed file doesn't replace the session. Its
        // reply tells us the earlier release has run, without sleeping.
        assert!(hover(&mut worker, 2, &closed).is_null());
        assert!(snapshot.upgrade().is_none());
        assert!(held.upgrade().is_none());
        for id in 3..7 {
            let documents = open(&format!("count = {id}"));
            assert_eq!(
                hover(&mut worker, id, &documents)["contents"]["value"],
                format!("count: {id}")
            );
            worker
                .start(&server, id as u64 + 1, &closed, true, 0, &current)
                .unwrap();
        }
    }

    #[test]
    fn diagnostics_reuse_analysis_and_an_edit_reuses_watched_files() {
        struct Disk {
            files: MemoryHost,
            reads: AtomicUsize,
        }
        impl Files for Disk {
            fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
                self.files.read_dir(path)
            }
            fn read_file(&self, path: &Path) -> io::Result<String> {
                if path.ends_with("other.gcsl") {
                    self.reads.fetch_add(1, Ordering::Relaxed);
                }
                self.files.read_file(path)
            }
            fn find_module(&self, _: &str, _: Option<&Path>) -> Option<std::path::PathBuf> {
                None
            }
        }
        let disk = Arc::new(Disk {
            files: MemoryHost::new()
                .with_file("/m/other.gcsl", "answer = 42")
                .with_file("/m/join.gcsl", "quantity = 1"),
            reads: AtomicUsize::new(0),
        });
        let uri = "file:///m/m%6Fd.gcsl";
        let path = Path::new("/m/mod.gcsl");
        let mut cached = None;
        let mut first: Option<Arc<Snapshot>> = None;
        let member = Path::new("/m/join.gcsl");
        let canonical = "file:///m/join.gcsl";
        // Opening and closing a known member can keep the untouched file.
        // A different URI spelling for the same path must update locations.
        for (revision, open, reads) in [
            (1, None, 1),
            (2, None, 1),
            (3, Some(canonical), 1),
            (4, None, 1),
            (5, Some("file:///m/%6Aoin.gcsl"), 2),
            (6, Some("file:///m/%6aoin.gcsl"), 3),
            (7, None, 4),
        ] {
            let text = if revision == 1 {
                "result = answer + missing"
            } else {
                "result = answer + quantity"
            };
            let document = Document::new(uri.parse().unwrap(), text.to_owned(), revision);
            let mut documents: Documents = Arc::new([(path.to_owned(), document)].into());
            if let Some(open) = open {
                Arc::make_mut(&mut documents).insert(
                    member.to_owned(),
                    Document::new(open.parse().unwrap(), "quantity = 2".to_owned(), 1),
                );
            }
            let token = Arc::new(());
            let query = Query::parse(lsp_server::Request::new(
                revision.into(),
                "textDocument/hover".to_owned(),
                serde_json::json!({
                    "textDocument":{"uri":uri}, "position":{"line":0,"character":11}
                }),
            ))
            .unwrap();
            let revision = revision as u64;
            let response = run(
                &mut cached,
                disk.clone(),
                Job {
                    request: Queued { query, revision },
                    documents: documents.clone(),
                    watching: true,
                    disk_revision: 0,
                    current: Arc::downgrade(&token),
                    wanted: Arc::downgrade(&token),
                },
                Encoding::Utf16,
                ClientOptions {
                    hover_markdown: false,
                    completion_snippets: false,
                },
            );
            assert!(
                response.response_result.unwrap()["contents"]["value"]
                    .as_str()
                    .unwrap()
                    .contains("answer")
            );
            let state = cached.as_ref().unwrap();
            let snapshot = state.snapshot.clone();
            let source = snapshot.sources.file(state.session.file(member).unwrap());
            assert_eq!(source.name(), open.unwrap_or(canonical));
            assert_eq!(
                source.text().as_ref(),
                if open.is_some() {
                    "quantity = 2"
                } else {
                    "quantity = 1"
                }
            );
            first.get_or_insert_with(|| snapshot.clone());
            let reports = analysis::check(
                disk.clone(),
                analysis::Job {
                    revision,
                    paths: [path.to_owned()].into(),
                    documents,
                    current: Arc::downgrade(&token),
                },
                Some(snapshot),
                Encoding::Utf16,
                false,
            );
            assert_eq!(reports.contains_key(uri), revision == 1);
            assert_eq!(disk.reads.load(Ordering::Relaxed), reads);
        }
        assert!(!first.unwrap().analysis.diagnostics.is_empty());
    }

    #[test]
    fn replies_from_before_an_edit_or_cancellation_are_not_sent() {
        let (server, client) = Connection::memory();
        let (jobs, _) = bounded(1);
        let (_, completed) = bounded(1);
        let id: RequestId = 1.into();
        let active = || Active::Request {
            id: id.clone(),
            revision: 3,
            _wanted: Arc::new(()),
        };
        let mut worker = Worker {
            jobs,
            completed,
            pending: VecDeque::new(),
            active: Some(active()),
            latest: Weak::new(),
        };
        let reply = || Completed {
            response: Response::new_ok(id.clone(), "old type"),
            revision: 3,
            snapshot: Weak::new(),
        };
        worker.finish(reply(), 4, &server).unwrap();
        let response = client.receiver.try_recv().unwrap();
        assert!(matches!(response, Message::Response(response)
            if response.response_result.as_ref().is_err_and(|error| error.code == ErrorCode::ContentModified as i32)));

        worker.active = Some(active());
        let cancelled = worker.cancel(&id).unwrap();
        assert_eq!(
            cancelled.response_result.unwrap_err().code,
            ErrorCode::RequestCanceled as i32
        );
        worker.finish(reply(), 3, &server).unwrap();
        assert!(client.receiver.try_recv().is_err());
    }
}
