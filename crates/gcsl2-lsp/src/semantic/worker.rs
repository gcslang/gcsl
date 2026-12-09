//! Analyze a program on demand and reuse its facts for the current edits.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, bounded};
use gcsl2::{
    Analysis, Files, Options, Sequential, SourceMap, Target, analyze_file, analyze_module, classify,
};
use lsp_server::{Connection, ErrorCode, RequestId, Response};

use crate::analysis::{Documents, EditorHost};
use crate::source::{Encoding, file_path};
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
}

pub(crate) struct Completed {
    response: Response,
    revision: u64,
}

pub(crate) struct Worker {
    jobs: Sender<Job>,
    pub(crate) completed: Receiver<Completed>,
    pending: VecDeque<Queued>,
    active: Option<Active>,
}

enum Active {
    Request(RequestId),
    // The request still occupies the worker until the checker returns.
    Cancelled,
}

impl Worker {
    pub(crate) fn new(
        disk: Arc<dyn Files>,
        encoding: Encoding,
        client_options: ClientOptions,
    ) -> Result<Self, Failure> {
        let (jobs, work) = bounded::<Job>(1);
        let (answers, completed) = bounded(1);
        std::thread::Builder::new()
            .name("gcsl2-analysis".into())
            .spawn(move || {
                let mut cached = None;
                for job in work {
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
                    if answers.send(Completed { response, revision }).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            jobs,
            completed,
            pending: VecDeque::new(),
            active: None,
        })
    }

    pub(crate) fn request(&mut self, query: Query, revision: u64) {
        self.pending.push_back(Queued { query, revision });
    }

    pub(crate) fn cancel(&mut self, id: &RequestId) -> Option<Response> {
        if matches!(&self.active, Some(Active::Request(active)) if active == id) {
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
    ) -> Result<(), Failure> {
        if self.active.is_some() {
            return Ok(());
        }
        while let Some(request) = self.pending.pop_front() {
            if request.revision != revision {
                connection.sender.send(outdated(request.query.id).into())?;
                continue;
            }
            let id = request.query.id.clone();
            self.jobs
                .send(Job {
                    request,
                    documents: documents.clone(),
                    watching,
                })
                .map_err(|_| "analysis worker stopped")?;
            self.active = Some(Active::Request(id));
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
        if matches!(self.active.take(), Some(Active::Request(_))) {
            let response = if result.revision == revision {
                result.response
            } else {
                outdated(result.response.id)
            };
            connection.sender.send(response.into())?;
        }
        Ok(())
    }
}

fn outdated(id: RequestId) -> Response {
    Response::new_err(
        id,
        ErrorCode::ContentModified as i32,
        "Source changed during analysis".into(),
    )
}

#[derive(PartialEq, Eq)]
enum Program {
    Module(PathBuf),
    File(PathBuf),
}

struct Snapshot {
    program: Program,
    revision: u64,
    analyzed_at: Instant,
    sources: SourceMap,
    analysis: Analysis,
}

fn run(
    cached: &mut Option<Snapshot>,
    disk: Arc<dyn Files>,
    job: Job,
    encoding: Encoding,
    client_options: ClientOptions,
) -> Response {
    let Queued {
        mut query,
        revision,
    } = job.request;
    let Some(path) = file_path(&query.uri) else {
        return Response::new_ok(query.id, ());
    };
    let host = Arc::new(EditorHost::new(disk, job.documents));
    let Some(document) = host.document(&path) else {
        return Response::new_ok(query.id, ());
    };
    query.uri = document.uri.clone();
    let options = Options::new();
    let program = match classify(host.clone(), &options, &path) {
        Ok(Target::Member { top, .. }) => Program::Module(top),
        Ok(Target::Alone { .. }) => Program::File(path),
        Err(error) => return unavailable(query.id, &error),
    };
    // When a client cannot watch disk changes, recheck periodically even
    // if the open buffers have not changed. A burst of requests can still
    // share one analysis.
    const UNWATCHED_FRESHNESS: Duration = Duration::from_secs(1);
    if let Some(snapshot) = cached.as_ref()
        && snapshot.revision == revision
        && snapshot.program == program
        && (job.watching || snapshot.analyzed_at.elapsed() < UNWATCHED_FRESHNESS)
    {
        return query.answer(
            &snapshot.sources,
            &snapshot.analysis,
            encoding,
            client_options,
        );
    }

    // Release the previous program before building a potentially large
    // analysis. One server retains at most one program's facts.
    *cached = None;
    let mut sources = SourceMap::new();
    let analysis = match &program {
        Program::Module(top) => analyze_module(&mut sources, host, &options, &Sequential, top),
        Program::File(file) => analyze_file(&mut sources, host, &options, &Sequential, file),
    };
    let mut analysis = match analysis {
        Ok(analysis) => analysis,
        Err(error) => return unavailable(query.id, &error),
    };
    let analyzed_at = Instant::now();
    analysis.diagnostics = Vec::new();
    let reply = query.answer(&sources, &analysis, encoding, client_options);
    *cached = Some(Snapshot {
        program,
        revision,
        analyzed_at,
        sources,
        analysis,
    });
    reply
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
    use lsp_server::Message;

    use super::*;

    #[test]
    fn replies_from_before_an_edit_or_cancellation_are_not_sent() {
        let (server, client) = Connection::memory();
        let (jobs, _) = bounded(1);
        let (_, completed) = bounded(1);
        let id: RequestId = 1.into();
        let mut worker = Worker {
            jobs,
            completed,
            pending: VecDeque::new(),
            active: Some(Active::Request(id.clone())),
        };
        let reply = || Completed {
            response: Response::new_ok(id.clone(), "old type"),
            revision: 3,
        };
        worker.finish(reply(), 4, &server).unwrap();
        let response = client.receiver.try_recv().unwrap();
        assert!(matches!(response, Message::Response(response)
            if response.response_result.as_ref().is_err_and(|error| error.code == ErrorCode::ContentModified as i32)));

        worker.active = Some(Active::Request(id.clone()));
        let cancelled = worker.cancel(&id).unwrap();
        assert_eq!(
            cancelled.response_result.unwrap_err().code,
            ErrorCode::RequestCanceled as i32
        );
        worker.finish(reply(), 3, &server).unwrap();
        assert!(client.receiver.try_recv().is_err());
    }
}
