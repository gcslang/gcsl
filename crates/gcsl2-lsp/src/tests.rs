//! End-to-end tests using an in-memory connection and a controllable disk.

use std::io;

use crossbeam_channel::{Receiver, Sender};
use gcsl2::{DirEntry, MemoryHost};
use serde_json::Value;

use super::*;

const TIMEOUT: Duration = Duration::from_secs(10);

struct SlowDisk {
    files: MemoryHost,
    reading: Sender<()>,
    resume: Receiver<()>,
}

impl Files for SlowDisk {
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        self.files.read_dir(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        if path.ends_with("other.gcsl") {
            let _ = self.reading.try_send(());
            // Dropping the sender unblocks all readers and any later reads.
            let _ = self.resume.recv();
        }
        self.files.read_file(path)
    }

    fn find_module(&self, _: &str, _: Option<&Path>) -> Option<PathBuf> {
        None
    }
}

#[test]
fn watched_symbol_search_refreshes_only_edited_documents_in_file_order() {
    let (reading, reads) = bounded(16);
    let (release, resume) = bounded(0);
    drop(release);
    let disk = SlowDisk {
        files: MemoryHost::new()
            .with_file("/m/mod.gcsl", "")
            .with_file("/m/other.gcsl", "item_first = 1")
            .with_file("/m/z.gcsl", "item_last = 2"),
        reading,
        resume,
    };
    let mut search = search::Search::new(Arc::new(disk), Encoding::Utf16).unwrap();
    search.watching = true;
    let (server, client) = Connection::memory();
    let current = Arc::new(());
    let mut query = |revision, index_revision, a: &str, b: &str| {
        let docs: BTreeMap<_, _> = [("p", a), ("t", b)]
            .into_iter()
            .map(|(name, text)| {
                let path = PathBuf::from(format!("/m/{name}.gcsl"));
                let uri = source::file_uri(&path).unwrap();
                (path, Document::new(uri, text.into(), revision as i32))
            })
            .collect();
        let paths = docs.keys().cloned().collect();
        let request = Request::new(
            (revision as i32).into(),
            "workspace/symbol".into(),
            json!({"query":"item"}),
        );
        assert!(search.request(request, revision).is_none());
        search
            .start(revision, index_revision, &paths, &Arc::new(docs), &current)
            .unwrap();
        let result = search.completed.recv_timeout(TIMEOUT).unwrap();
        search.finish(result, revision, &server).unwrap();
        let Message::Response(response) = client.receiver.recv_timeout(TIMEOUT).unwrap() else {
            panic!("expected workspace symbol response");
        };
        response
            .response_result
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        query(1, 1, "", "item_b = 2"),
        ["item_first", "item_b", "item_last"]
    );
    assert_eq!(reads.try_iter().count(), 1);
    assert_eq!(
        query(3, 1, "item_a = 3", ""),
        ["item_first", "item_a", "item_last"]
    );
    assert_eq!(reads.try_iter().count(), 0);
    // A save followed by another edit before the next search.
    assert_eq!(
        query(5, 4, "item_a = 3", "item_c = 4"),
        ["item_first", "item_a", "item_c", "item_last"]
    );
    assert_eq!(reads.try_iter().count(), 1);
}

#[test]
fn a_quick_fix_request_rechecks_each_closed_source_once_even_on_mismatch() {
    use crate::analysis::{Fix, FixFile, Report};

    let (reading, reads) = bounded(32);
    let (release, resume) = bounded(0);
    drop(release);
    let path = "/m/other.gcsl";
    let uri = "file:///m/other.gcsl";
    let disk = SlowDisk {
        files: MemoryHost::new().with_file(path, "value = 1"),
        reading,
        resume,
    };
    let current: Arc<str> = "value = 1".into();
    let stale: Arc<str> = "value = 2".into();
    let fixes = (0..12)
        .map(|i| Fix {
            title: format!("fix {i}"),
            preferred: true,
            files: vec![FixFile {
                uri: uri.parse().unwrap(),
                path: path.into(),
                text: if i % 2 == 0 {
                    current.clone()
                } else {
                    stale.clone()
                },
                edits: vec![lsp_types::TextEdit::default()],
            }],
        })
        .collect();
    let reports = Reports::from([(
        uri.into(),
        vec![Report {
            diagnostic: lsp_types::Diagnostic::default(),
            fixes,
        }],
    )]);
    for versioned in [false, true] {
        let params = serde_json::from_value(json!({
            "textDocument": {"uri":uri},
            "range": {"start":{"line":0,"character":0},"end":{"line":0,"character":1}},
            "context": {"diagnostics":[]}
        }))
        .unwrap();
        let actions =
            actions::quick_fixes(&reports, &Documents::default(), &disk, versioned, params);
        assert_eq!(actions.len(), 6);
        assert_eq!(reads.try_iter().count(), 2);
    }
}

#[test]
fn cancel_active_and_queued_requests_while_the_worker_is_blocked() {
    let (server, client) = Connection::memory();
    let (reading, started) = bounded(1);
    let (release, resume) = bounded(0);
    let disk = SlowDisk {
        files: MemoryHost::new().with_file("/m/other.gcsl", "fn answer(): Int { 42 }"),
        reading,
        resume,
    };
    let worker = std::thread::spawn(move || serve_connection(&server, Arc::new(disk)));
    let request = |id: i32, method: &str, params: Value| {
        let message = Request::new(id.into(), method.to_owned(), params);
        client.sender.send(message.into()).unwrap();
    };
    let notify = |method: &str, params: Value| {
        let message = Notification::new(method.to_owned(), params);
        client.sender.send(message.into()).unwrap();
    };
    let response = |id: i32| loop {
        if let Message::Response(reply) = client.receiver.recv_timeout(TIMEOUT).unwrap() {
            assert_eq!(reply.id, id.into());
            break reply.response_result;
        }
    };

    request(0, "initialize", json!({"capabilities":{}}));
    response(0).unwrap();
    notify("initialized", json!({}));
    let uri = "file:///m/mod.gcsl";
    notify(
        "textDocument/didOpen",
        json!({"textDocument":{
            "uri":uri, "languageId":"gcsl2", "version":1, "text":"fn read(): Int { answer() }"
        }}),
    );
    let hover = |id| {
        request(
            id,
            "textDocument/hover",
            json!({
                "textDocument":{"uri":uri}, "position":{"line":0,"character":4}
            }),
        )
    };
    hover(1);
    started.recv_timeout(TIMEOUT).unwrap();
    hover(2);
    hover(3);
    // Duplicate cancellation must not produce a duplicate reply.
    for id in [1, 1, 2] {
        notify("$/cancelRequest", json!({"id":id}));
    }
    for id in [1, 2] {
        assert_eq!(
            response(id).unwrap_err().code,
            ErrorCode::RequestCanceled as i32
        );
    }
    notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri, "version":2},
            "contentChanges":[{"text":"fn read(): String { \"done\" }"}]
        }),
    );
    // Wait for the server to process the edit while analysis is still blocked.
    request(
        4,
        "textDocument/documentSymbol",
        json!({"textDocument":{"uri":uri}}),
    );
    response(4).unwrap();
    hover(5);
    drop(release);
    assert_eq!(
        response(3).unwrap_err().code,
        ErrorCode::ContentModified as i32
    );
    assert_eq!(
        response(5).unwrap()["contents"]["value"],
        "fn read(): String"
    );

    request(6, "shutdown", Value::Null);
    response(6).unwrap();
    notify("exit", Value::Null);
    worker.join().unwrap().unwrap();
}
