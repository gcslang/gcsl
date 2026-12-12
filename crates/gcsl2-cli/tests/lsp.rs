//! Running the language server through its standard input and output.

use std::io::BufReader;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use lsp_server::{Message, Notification, Request, Response};
use serde_json::{Value, json};
use url::Url;

#[test]
fn diagnostics_follow_version_changes_and_clear_against_an_empty_overlay() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("a.gcsl");
    let error = "value = neverDeclared\n";
    std::fs::write(&path, error).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    let published = |server: &Server, path: &Path, version: Value| {
        let Message::Notification(note) = server.receive() else {
            panic!("expected published diagnostics");
        };
        assert_eq!(note.method, "textDocument/publishDiagnostics");
        assert_eq!(note.params["uri"], uri(path));
        assert_eq!(note.params["version"], version);
        note.params["diagnostics"].clone()
    };
    server.open(&path, error);
    let original = published(&server, &path, json!(1));
    assert_eq!(original.as_array().unwrap().len(), 1);
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&path),"version":2},
            "contentChanges":[{"text":error}]
        }),
    );
    assert_eq!(published(&server, &path, json!(2)), original);

    // Unchanged diagnostics for a.gcsl would be sent before z.gcsl.
    let other = dir.join("z.gcsl");
    server.open(&other, "z = absent\n");
    published(&server, &other, json!(1));
    let close = json!({"textDocument":{"uri":uri(&path)}});
    server.notify("textDocument/didClose", close.clone());
    assert_eq!(published(&server, &path, Value::Null), original);
    server.open(&path, "");
    assert_eq!(published(&server, &path, json!(1)), json!([]));
    server.notify("textDocument/didClose", close);
    assert_eq!(published(&server, &path, Value::Null), original);
    server.open(&path, error);
    assert_eq!(published(&server, &path, json!(1)), original);
    server.stop(2);
}

#[test]
fn a_module_error_follows_the_unsaved_text_and_is_cleared() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let opened = dir.join("mod.gcsl");
    let sibling = dir.join("uses space.gcsl");
    let prefix = "label = \"😀\"; number = ";
    let original = format!("{prefix}1\r\n");
    let edited = format!("{prefix}\"one\"\r\n");
    std::fs::write(&opened, &original).unwrap();
    std::fs::write(&sibling, "value = number + 1\n").unwrap();

    let mut server = Server::start(dir);
    let capabilities = server.request(
        1,
        "initialize",
        json!({
            "capabilities": {"workspace": {"didChangeWatchedFiles": {"dynamicRegistration": true}}},
            "workspaceFolders": [{"uri": uri(dir), "name": "module"}]
        }),
    );
    assert_eq!(capabilities["capabilities"]["positionEncoding"], "utf-16");
    assert_eq!(
        capabilities["capabilities"]["textDocumentSync"]["change"],
        2
    );
    server.notify("initialized", json!({}));
    let Message::Request(watch) = server.receive() else {
        panic!("expected the file watch registration");
    };
    assert_eq!(watch.method, "client/registerCapability");
    server.send(Response::new_ok(watch.id, Value::Null).into());
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": uri(&opened), "languageId": "gcsl2", "version": 1, "text": original
        }}),
    );

    let column = prefix.encode_utf16().count();
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri(&opened), "version": 2},
            "contentChanges": [{"range": {
                "start": {"line": 0, "character": column},
                "end": {"line": 0, "character": column + 1}
            }, "text": "\"one\""}]
        }),
    );
    let error = server.diagnostics(&sibling);
    assert_eq!(error.as_array().unwrap().len(), 1);
    assert_eq!(error[0]["severity"], 1);
    let message = error[0]["message"]
        .as_str()
        .unwrap()
        .lines()
        .next()
        .unwrap();
    assert_eq!(std::fs::read_to_string(&opened).unwrap(), original);

    std::fs::write(&opened, &edited).unwrap();
    server.notify(
        "textDocument/didSave",
        json!({"textDocument": {"uri": uri(&opened)}}),
    );
    let output = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(["check", "--color", "never", "."])
        .current_dir(dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains(message));

    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri(&opened), "version": 3},
            "contentChanges": [{"text": &original}]
        }),
    );
    assert_eq!(server.diagnostics(&sibling), json!([]));

    // Closing an unsaved fix returns the checker to the saved error.
    server.notify(
        "textDocument/didClose",
        json!({"textDocument": {"uri": uri(&opened)}}),
    );
    assert_eq!(
        server.diagnostics(&sibling)[0]["message"],
        error[0]["message"]
    );

    std::fs::write(&sibling, "value = number\n").unwrap();
    server.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{
            "uri": uri(&sibling), "type": 2
        }]}),
    );
    assert_eq!(server.diagnostics(&sibling), json!([]));

    std::fs::write(
        &sibling,
        "import dependency from extra\nvalue = dependency\n",
    )
    .unwrap();
    server.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{
            "uri": uri(&sibling), "type": 2
        }]}),
    );
    let missing = server.diagnostics(&sibling);
    assert_eq!(missing[0]["severity"], 1);
    assert!(missing[0]["message"].as_str().unwrap().contains("extra"));

    let extra = dir.join("extra/defs.gcsl");
    std::fs::create_dir(extra.parent().unwrap()).unwrap();
    std::fs::write(&extra, "dependency = 1\n").unwrap();
    server.notify(
        "workspace/didChangeWatchedFiles",
        json!({"changes": [{
            "uri": uri(&extra), "type": 1
        }]}),
    );
    assert_eq!(server.diagnostics(&sibling), json!([]));

    server.request(2, "shutdown", Value::Null);
    server.notify("exit", Value::Null);
    assert!(server.child.wait().unwrap().success());
}

#[test]
fn a_script_inside_a_module_uses_its_own_scope_and_unsaved_text() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let script = dir.join("tool.gcsls");
    let good = "import count from lib\ncount // 0\n";
    let bad = "import count from lib\ncount + module_only\n";
    std::fs::write(dir.join("mod.gcsl"), "module_only = 1\n").unwrap();
    std::fs::create_dir(dir.join("lib")).unwrap();
    std::fs::write(dir.join("lib/defs.gcsl"), "count = 3\n").unwrap();
    std::fs::write(&script, good).unwrap();

    let mut server = Server::start(dir);
    server.request(1, "initialize", json!({"capabilities": {}}));
    server.notify("initialized", json!({}));
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": uri(&script), "languageId": "gcsl2", "version": 1, "text": good
        }}),
    );
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri(&script), "version": 2},
            "contentChanges": [{"text": bad}]
        }),
    );
    let error = server.diagnostics(&script);
    assert_eq!(error.as_array().unwrap().len(), 1);
    assert_eq!(error[0]["severity"], 1);
    let message = error[0]["message"]
        .as_str()
        .unwrap()
        .lines()
        .next()
        .unwrap();
    assert!(message.contains("module_only"), "{message}");
    assert_eq!(std::fs::read_to_string(&script).unwrap(), good);

    std::fs::write(&script, bad).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
        .args(["check", "--color", "never", "tool.gcsls"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains(message));

    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri(&script), "version": 3},
            "contentChanges": [{"text": good}]
        }),
    );
    assert_eq!(server.diagnostics(&script), json!([]));
    server.request(2, "shutdown", Value::Null);
    server.notify("exit", Value::Null);
    assert!(server.child.wait().unwrap().success());
}

fn uri(path: &Path) -> String {
    Url::from_file_path(path).unwrap().to_string()
}

#[test]
fn syntax_requests_read_the_unsaved_buffer_even_with_an_error() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("tool.gcsls");
    let text = concat!(
        "fn outer(): Int {\r\n",
        "  let labels = [\r\n",
        "    \"😀\"\r\n",
        "  ]\r\n",
        "  let result = 1\r\n",
        "  result\r\n",
        "}\r\n",
        "fn unfinished(\r\n",
        "fn later(): Int { 2 }\r\n",
        "defkind demo(name: String, body: Thunk<Int>): Int { body() }\r\n",
        "demo example(): Int { 1 }\r\n",
        "property rating(value: Int)\r\n",
    );
    std::fs::write(&path, "saved = 1\n").unwrap();
    let mut server = Server::start(dir);
    let capabilities = server.request(
        1,
        "initialize",
        json!({"capabilities": {
            "textDocument": {
                "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                "foldingRange": {"lineFoldingOnly": true}
            }
        }}),
    );
    for capability in [
        "documentSymbolProvider",
        "foldingRangeProvider",
        "selectionRangeProvider",
    ] {
        assert_eq!(capabilities["capabilities"][capability], true);
    }
    server.notify("initialized", json!({}));
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": uri(&path), "languageId": "gcsl2", "version": 1, "text": text
        }}),
    );
    let params = json!({"textDocument": {"uri": uri(&path)}});
    let symbols = server.request(2, "textDocument/documentSymbol", params.clone());
    assert_eq!(symbols[0]["name"], "outer");
    assert_eq!(symbols[0]["kind"], 12);
    assert_eq!(
        symbols[0]["selectionRange"],
        json!({
            "start": {"line": 0, "character": 3},
            "end": {"line": 0, "character": 8}
        })
    );
    assert_eq!(symbols[0]["children"][0]["name"], "labels");
    assert_eq!(symbols[0]["children"][1]["name"], "result");
    assert_eq!(symbols[1]["name"], "unfinished");
    assert_eq!(symbols[2]["name"], "later");
    assert_eq!(symbols[3]["name"], "demo");
    assert_eq!(symbols[4]["name"], "example");
    assert_eq!(symbols[5]["name"], "rating");
    let folds = server.request(3, "textDocument/foldingRange", params.clone());
    assert_eq!(
        folds,
        json!([
            {"startLine": 0, "endLine": 5},
            {"startLine": 1, "endLine": 2}
        ])
    );
    let mut selections = params;
    selections["positions"] = json!([{"line": 2, "character": 5}, {"line": 5, "character": 4}]);
    let ranges = server.request(4, "textDocument/selectionRange", selections);
    assert_eq!(ranges.as_array().unwrap().len(), 2);
    assert_eq!(
        ranges[0]["range"],
        json!({
            "start": {"line": 2, "character": 5},
            "end": {"line": 2, "character": 7}
        })
    );
    assert_eq!(ranges[0]["parent"]["range"]["start"]["character"], 4);
    assert_eq!(ranges[1]["range"]["start"]["character"], 2);
    assert_eq!(ranges[1]["range"]["end"]["character"], 8);

    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri(&path), "version": 2},
            "contentChanges": [{"text": "renamed = 2\r\n"}]
        }),
    );
    let symbols = server.request(
        5,
        "textDocument/documentSymbol",
        json!({"textDocument": {"uri": uri(&path)}}),
    );
    assert_eq!(symbols[0]["name"], "renamed");
    assert_eq!(symbols.as_array().unwrap().len(), 1);
    server.request(6, "shutdown", Value::Null);
    server.notify("exit", Value::Null);
    assert!(server.child.wait().unwrap().success());
}

#[test]
fn quick_fixes_use_the_checked_version_and_disappear_after_an_edit() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("tool.gcsls");
    let text = "let mut count = 1\ncount\n";
    std::fs::write(&path, text).unwrap();
    let mut server = Server::start(dir);
    let capabilities = server.request(1, "initialize", json!({"capabilities": {
        "workspace": {"workspaceEdit": {"documentChanges": true}},
        "textDocument": {"codeAction": {"codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["quickfix"]}}}}
    }}));
    assert_eq!(
        capabilities["capabilities"]["codeActionProvider"]["codeActionKinds"],
        json!(["quickfix"])
    );
    server.notify("initialized", json!({}));
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": uri(&path), "languageId": "gcsl2", "version": 7, "text": text
        }}),
    );
    let diagnostics = server.diagnostics(&path);
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap()
            .contains("never changes"),
        "{diagnostics}"
    );
    let params = json!({
        "textDocument": {"uri": uri(&path)},
        "range": diagnostics[0]["range"],
        "context": {"diagnostics": diagnostics, "only": ["quickfix"]}
    });
    let actions = server.request(2, "textDocument/codeAction", params.clone());
    assert_eq!(actions.as_array().unwrap().len(), 1);
    assert_eq!(actions[0]["title"], "remove `mut`");
    assert_eq!(actions[0]["isPreferred"], true);
    assert_eq!(
        actions[0]["edit"]["documentChanges"],
        json!([{
            "textDocument": {"uri": uri(&path), "version": 7},
            "edits": [{
                "range": {
                    "start": {"line": 0, "character": 4},
                    "end": {"line": 0, "character": 8}
                },
                "newText": ""
            }]
        }])
    );
    let mut other_kind = params.clone();
    other_kind["context"]["only"] = json!(["refactor"]);
    assert_eq!(
        server.request(3, "textDocument/codeAction", other_kind),
        json!([])
    );
    let mut elsewhere = params.clone();
    elsewhere["range"] =
        json!({"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 0}});
    assert_eq!(
        server.request(4, "textDocument/codeAction", elsewhere),
        json!([])
    );

    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument": {"uri": uri(&path), "version": 8},
            "contentChanges": [{"text": text.replace("mut ", "")}]
        }),
    );
    assert_eq!(
        server.request(5, "textDocument/codeAction", params),
        json!([])
    );
    assert_eq!(server.diagnostics(&path), json!([]));
    server.request(6, "shutdown", Value::Null);
    server.notify("exit", Value::Null);
    assert!(server.child.wait().unwrap().success());
}

#[test]
fn a_possible_fix_for_a_closed_file_checks_disk_and_supports_plain_edits() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let root = dir.join("mod.gcsl");
    let member = dir.join("member.gcsl");
    let text = "total = 1\n";
    std::fs::write(&root, text).unwrap();
    std::fs::write(&member, "result = totl + 1\n").unwrap();
    let mut server = Server::start(dir);
    server.request(1, "initialize", json!({"capabilities": {
        "textDocument": {"codeAction": {"codeActionLiteralSupport": {"codeActionKind": {"valueSet": ["quickfix"]}}}}
    }}));
    server.notify("initialized", json!({}));
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": uri(&root), "languageId": "gcsl2", "version": 1, "text": text
        }}),
    );
    let diagnostics = server.diagnostics(&member);
    let params = json!({
        "textDocument": {"uri": uri(&member)},
        "range": diagnostics[0]["range"],
        "context": {"diagnostics": diagnostics}
    });
    let actions = server.request(2, "textDocument/codeAction", params.clone());
    assert_eq!(actions.as_array().unwrap().len(), 1);
    assert_eq!(actions[0]["isPreferred"], false);
    assert_eq!(
        actions[0]["edit"]["changes"][uri(&member)][0]["newText"],
        "total"
    );
    std::fs::write(&member, "result = total + 1\n").unwrap();
    assert_eq!(
        server.request(3, "textDocument/codeAction", params),
        json!([])
    );
    let symbols = server.request(
        4,
        "textDocument/documentSymbol",
        json!({"textDocument": {"uri": uri(&root)}}),
    );
    assert_eq!(symbols[0]["name"], "total");
    assert_eq!(symbols[0]["location"]["uri"], uri(&root));
    server.request(5, "shutdown", Value::Null);
    server.notify("exit", Value::Null);
    assert!(server.child.wait().unwrap().success());
}

#[test]
fn unsaved_directories_are_visible_to_every_worker() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    std::fs::write(dir.join("mod.gcsl"), "base = 40\n").unwrap();
    let file = dir.join("new/deep/alone.gcsl");
    let text = "fn counter(x: Int): Int { x + base }\nbad = absent\n";
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&file, text);
    let diagnostics = server.diagnostics(&file);
    assert_eq!(diagnostics.as_array().unwrap().len(), 1, "{diagnostics}");
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .unwrap()
            .contains("absent")
    );
    let position = json!({
        "textDocument": {"uri": uri(&file)}, "position":{"line":0,"character":5}
    });
    let hover = server.request(2, "textDocument/hover", position.clone());
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("counter(x: Int)")
    );
    let query = json!({"query":"counter"});
    let symbols = server.request(3, "workspace/symbol", query.clone());
    assert_eq!(symbols[0]["location"]["uri"], uri(&file));
    assert!(!file.parent().unwrap().exists());

    // A new marker cuts off the old module's scope. Closing it without
    // saving rejoins the module and clears the additional error.
    let marker = dir.join("new/mod.gcsl");
    server.open(&marker, "");
    let diagnostics = server.diagnostics(&file);
    assert!(
        diagnostics
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"].as_str().unwrap().contains("base")),
        "{diagnostics}"
    );
    server.notify(
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&marker)}}),
    );
    assert_eq!(server.diagnostics(&file).as_array().unwrap().len(), 1);
    server.notify(
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&file)}}),
    );
    assert_eq!(server.diagnostics(&file), json!([]));
    assert_eq!(
        server.request(4, "workspace/symbol", query.clone()),
        json!([])
    );

    // Save a new buffer, then close it. Search must use the disk version.
    server.open(&file, text);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    server.notify(
        "textDocument/didSave",
        json!({"textDocument":{"uri":uri(&file)}}),
    );
    assert_eq!(server.request(5, "textDocument/hover", position), hover);
    server.notify(
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&file)}}),
    );
    assert_eq!(server.request(6, "workspace/symbol", query), symbols);
    server.stop(7);
}

#[test]
fn semantic_reuse_respects_watched_and_unwatched_disk_changes() {
    for watching in [false, true] {
        let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let dir = directory.path();
        let path = dir.join("mod.gcsl");
        let sibling = dir.join("sibling.gcsl");
        std::fs::write(&path, "").unwrap();
        std::fs::write(&sibling, "fn greeting(): Int { 1 }").unwrap();
        let mut server = Server::start(dir);
        server.request(1, "initialize", json!({
            "capabilities": {"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":watching}}}
        }));
        server.notify("initialized", json!({}));
        if watching {
            let Message::Request(watch) = server.receive() else {
                panic!("missing watch request")
            };
            server.send(Response::new_ok(watch.id, Value::Null).into());
        }
        server.open(&path, "greeting()");
        let position = json!({
            "textDocument": {"uri": uri(&path)}, "position":{"line":0,"character":3}
        });
        let hover = server.request(2, "textDocument/hover", position.clone());
        assert_eq!(hover["contents"]["value"], "fn greeting(): Int");
        std::fs::write(&sibling, "fn greeting(): String { \"new\" }").unwrap();
        if watching {
            server.notify(
                "workspace/didChangeWatchedFiles",
                json!({"changes":[{"uri":uri(&sibling), "type":2}]}),
            );
        }
        server.notify(
            "textDocument/didChange",
            json!({
                "textDocument":{"uri":uri(&path),"version":2},
                "contentChanges":[{"text":"greeting()\n"}]
            }),
        );
        let hover = server.request(3, "textDocument/hover", position);
        assert_eq!(hover["contents"]["value"], "fn greeting(): String");
        server.stop(4);
    }
}

#[test]
fn closing_a_member_or_module_marker_reveals_the_current_disk_state() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let file = dir.join("main.gcsl");
    let marker = dir.join("mod.gcsl");
    let member = dir.join("answer.gcsl");
    std::fs::write(&marker, "").unwrap();
    std::fs::write(&member, "fn answer(): Int { 1 }").unwrap();
    let mut server = Server::start_watching(dir);
    server.open(&file, "answer()");
    let at = json!({"textDocument":{"uri":uri(&file)}, "position":{"line":0,"character":1}});
    let hover = |server: &mut Server, id| {
        server.request(id, "textDocument/hover", at.clone())["contents"]["value"].clone()
    };
    let close = |server: &mut Server, path: &Path| {
        server.notify(
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(path)}}),
        );
    };
    assert_eq!(hover(&mut server, 2), "fn answer(): Int");
    server.open(&member, "fn answer(): String { \"overlay\" }");
    assert_eq!(hover(&mut server, 3), "fn answer(): String");
    std::fs::remove_file(&member).unwrap();
    server.disk_change(&member, 3);
    assert_eq!(hover(&mut server, 4), "fn answer(): String");
    close(&mut server, &member);
    assert_eq!(
        server.request(5, "textDocument/definition", at.clone()),
        json!([])
    );

    server.open(&member, "fn answer(): String { \"overlay\" }");
    std::fs::write(&member, "fn answer(): Bool { true }").unwrap();
    server.disk_change(&member, 1);
    assert_eq!(hover(&mut server, 6), "fn answer(): String");
    close(&mut server, &member);
    assert_eq!(hover(&mut server, 7), "fn answer(): Bool");

    server.open(&marker, "");
    std::fs::remove_file(&marker).unwrap();
    server.disk_change(&marker, 3);
    assert_eq!(hover(&mut server, 8), "fn answer(): Bool");
    close(&mut server, &marker);
    assert_eq!(
        server.request(9, "textDocument/definition", at.clone()),
        json!([])
    );
    std::fs::write(&marker, "").unwrap();
    server.disk_change(&marker, 1);
    assert_eq!(hover(&mut server, 10), "fn answer(): Bool");
    server.stop(11);
}

#[test]
fn imported_members_refresh_after_directory_events_and_multiple_watcher_batches() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let file = dir.join("mod.gcsl");
    let dep = dir.join("dep");
    let member = dep.join("member.gcsl");
    std::fs::create_dir(&dep).unwrap();
    std::fs::write(&member, "fn answer(): Int { 42 }").unwrap();
    let mut server = Server::start_watching(dir);
    server.open(&file, "import dep\nresult = dep.answer()\n");
    let at = json!({"textDocument":{"uri":uri(&file)}, "position":{"line":1,"character":14}});
    let hover = |server: &mut Server, id| {
        server.request(id, "textDocument/hover", at.clone())["contents"]["value"].clone()
    };
    assert_eq!(hover(&mut server, 2), "fn answer(): Int");

    // No query between changes. Looking only at the last batch would
    // leave the imported signature stale.
    std::fs::write(&member, "fn answer(): Bool { true }").unwrap();
    server.disk_change(&member, 2);
    let sibling = dir.join("other.gcsl");
    std::fs::write(&sibling, "other = 1").unwrap();
    server.disk_change(&sibling, 1);
    assert_eq!(hover(&mut server, 3), "fn answer(): Bool");

    // The editor reports the directory only, even when the new contents
    // use exactly the same file name.
    std::fs::remove_file(&member).unwrap();
    std::fs::remove_dir(&dep).unwrap();
    server.disk_change(&dep, 3);
    assert_eq!(
        server.request(4, "textDocument/definition", at.clone()),
        json!([])
    );
    std::fs::create_dir(&dep).unwrap();
    std::fs::write(&member, "fn answer(): String { \"fresh\" }").unwrap();
    server.disk_change(&dep, 1);
    assert_eq!(hover(&mut server, 5), "fn answer(): String");
    server.stop(6);
}

#[test]
#[cfg(unix)]
fn a_watch_event_for_the_target_refreshes_every_import_alias() {
    use std::os::unix::fs::symlink;

    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let file = dir.join("mod.gcsl");
    let source = dir.join("provider/value.gcsl");
    for folder in ["provider", "byfile", "byhard"] {
        std::fs::create_dir(dir.join(folder)).unwrap();
    }
    std::fs::write(&source, "answer = 1").unwrap();
    symlink(dir.join("provider"), dir.join("bydir")).unwrap();
    symlink(&source, dir.join("byfile/value.gcsl")).unwrap();
    std::fs::hard_link(&source, dir.join("byhard/value.gcsl")).unwrap();
    let mut server = Server::start_watching(dir);
    server.open(
        &file,
        concat!(
            "import bydir\nimport byfile\nimport byhard\n",
            "a = bydir.answer\nb = byfile.answer\nc = byhard.answer\n",
        ),
    );
    for (version, expected) in [(1, "answer: 1"), (2, "answer: 2")] {
        if version == 2 {
            // A watcher may report only the physical target. Refreshing
            // that lexical path alone leaves all three imports stale.
            std::fs::write(&source, "answer = 2").unwrap();
            server.disk_change(&source, 2);
        }
        for line in 3..6 {
            let hover = server.request(
                version * 10 + line,
                "textDocument/hover",
                json!({
                    "textDocument":{"uri":uri(&file)}, "position":{"line":line,"character":13}
                }),
            );
            assert_eq!(hover["contents"]["value"], expected);
        }
    }
    server.stop(30);
}

#[test]
fn registering_a_watcher_refreshes_changes_missed_during_registration() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let sibling = dir.join("sibling.gcsl");
    std::fs::write(&path, "").unwrap();
    std::fs::write(&sibling, "fn answer(): Int { 42 }").unwrap();
    let mut server = Server::start(dir);
    server.request(
        1,
        "initialize",
        json!({
            "capabilities": {"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true}}}
        }),
    );
    server.notify("initialized", json!({}));
    let Message::Request(watch) = server.receive() else {
        panic!("missing watch request")
    };
    server.open(&path, "answer()");
    let position = json!({
        "textDocument": {"uri": uri(&path)}, "position":{"line":0,"character":3}
    });
    let hover = server.request(2, "textDocument/hover", position.clone());
    assert_eq!(hover["contents"]["value"], "fn answer(): Int");

    // There was no watcher yet to send didChangeWatchedFiles.
    std::fs::write(&sibling, "fn answer(): String { \"new\" }").unwrap();
    server.send(Response::new_ok(watch.id, Value::Null).into());
    let hover = server.request(3, "textDocument/hover", position.clone());
    assert_eq!(hover["contents"]["value"], "fn answer(): String");

    // A save is an independent synchronization point, even before a
    // matching file notification arrives.
    std::fs::write(&sibling, "fn answer(): Int { 42 }").unwrap();
    server.notify(
        "textDocument/didSave",
        json!({"textDocument":{"uri":uri(&path)}}),
    );
    let hover = server.request(4, "textDocument/hover", position);
    assert_eq!(hover["contents"]["value"], "fn answer(): Int");
    server.stop(5);
}

#[test]
fn workspace_symbols_find_unopened_members_and_follow_unsaved_and_saved_edits() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let module = dir.join("module");
    let root = module.join("mod.gcsl");
    let member = module.join("more definitions.gcsl");
    let nested = module.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(&root, "fn start(): Int { 1 }\n").unwrap();
    std::fs::write(
        &member,
        "fn starter(): Int { let start_local = 2; start_local }\n",
    )
    .unwrap();
    std::fs::write(nested.join("mod.gcsl"), "fn start_nested(): Int { 3 }\n").unwrap();
    std::fs::write(module.join("tools.gcsls"), "fn start_script(): Int { 4 }\n").unwrap();

    let mut server = Server::start(dir);
    let capabilities = server.request(
        1,
        "initialize",
        json!({
            "capabilities": {"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true}}},
            "workspaceFolders": [{"uri":uri(dir), "name":"project"}]
        }),
    );
    assert_eq!(
        capabilities["capabilities"]["workspaceSymbolProvider"],
        true
    );
    server.notify("initialized", json!({}));
    let Message::Request(watch) = server.receive() else {
        panic!("expected the file watch registration");
    };
    assert_eq!(watch.method, "client/registerCapability");
    server.send(Response::new_ok(watch.id, Value::Null).into());
    assert_eq!(
        server.request(2, "workspace/symbol", json!({"query":"start"})),
        json!([])
    );
    server.notify(
        "textDocument/didOpen",
        json!({"textDocument": {
            "uri": uri(&root), "languageId": "gcsl2", "version": 1,
            "text": "fn start(): Int { 1 }\n"
        }}),
    );

    let symbols = server.request(3, "workspace/symbol", json!({"query":"START"}));
    assert_eq!(symbols.as_array().unwrap().len(), 2, "{symbols}");
    assert_eq!(symbols[0]["name"], "start");
    assert_eq!(symbols[1]["name"], "starter");
    assert_eq!(
        symbols[1]["location"],
        json!({
            "uri": uri(&member), "range": {
                "start":{"line":0, "character":3}, "end":{"line":0, "character":10}
            }
        })
    );
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&root), "version":2},
            "contentChanges":[{"text":"fn fresh_start(): Int { 1 }\n"}]
        }),
    );
    let symbols = server.request(4, "workspace/symbol", json!({"query":"fresh"}));
    assert_eq!(symbols[0]["name"], "fresh_start");
    assert!(
        std::fs::read_to_string(&root)
            .unwrap()
            .contains("fn start(")
    );

    std::fs::write(&member, "type StartAfterRename = Int\n").unwrap();
    server.notify(
        "workspace/didChangeWatchedFiles",
        json!({
            "changes":[{"uri":uri(&member), "type":2}]
        }),
    );
    let symbols = server.request(5, "workspace/symbol", json!({"query":"afterrename"}));
    assert_eq!(symbols.as_array().unwrap().len(), 1, "{symbols}");
    assert_eq!(symbols[0]["name"], "StartAfterRename");
    assert_eq!(symbols[0]["location"]["uri"], uri(&member));

    server.notify(
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&root)}}),
    );
    assert_eq!(
        server.request(6, "workspace/symbol", json!({"query":"fresh"})),
        json!([])
    );
    server.request(7, "shutdown", Value::Null);
    server.notify("exit", Value::Null);
    assert!(server.child.wait().unwrap().success());
}

#[test]
fn removing_a_workspace_retires_its_programs_when_their_last_buffer_closes() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let parent = dir.join("a");
    let nested = parent.join("b");
    let other = dir.join("c");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::create_dir(&other).unwrap();
    let folder =
        |path: &Path| json!({"uri":uri(path),"name":path.file_name().unwrap().to_str().unwrap()});
    let mut server = Server::start(dir);
    server.request(
        1,
        "initialize",
        json!({
            "capabilities": {},
            "workspaceFolders": [folder(&parent), folder(&nested), folder(&other)]
        }),
    );
    server.notify("initialized", json!({}));
    let programs = [
        (parent.join("mod.gcsl"), "item_parent = missing"),
        (nested.join("mod.gcsl"), "item_nested = 2"),
        (other.join("mod.gcsl"), "item_other = 3"),
    ];
    for (path, text) in &programs {
        std::fs::write(path, text).unwrap();
        server.open(path, text);
    }
    assert_eq!(
        server.diagnostics(&programs[0].0).as_array().unwrap().len(),
        1
    );
    server.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({
            "event":{"removed":[folder(&parent),folder(&other)], "added":[]}
        }),
    );
    let symbols = |server: &mut Server, id| {
        server
            .request(id, "workspace/symbol", json!({"query":"item_"}))
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["name"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(symbols(&mut server, 2).len(), 3);
    server.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({
            "event":{"removed":[], "added":[folder(&other)]}
        }),
    );
    for (path, _) in &programs {
        server.notify(
            "textDocument/didClose",
            json!({"textDocument":{"uri":uri(path)}}),
        );
    }
    // Keep the separately registered nested folder, and the one that was
    // added again. The closed parent's saved error must disappear too.
    assert_eq!(server.diagnostics(&programs[0].0), json!([]));
    assert_eq!(symbols(&mut server, 3), ["item_nested", "item_other"]);
    server.notify(
        "workspace/didChangeWorkspaceFolders",
        json!({
            "event":{"removed":[folder(&nested),folder(&other)], "added":[]}
        }),
    );
    assert!(symbols(&mut server, 4).is_empty());
    server.stop(5);
}

#[test]
fn semantic_requests_resolve_imports_types_and_uses() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let root = dir.join("mod.gcsl");
    let shared = dir.join("lib/shared.gcsl");
    std::fs::create_dir_all(shared.parent().unwrap()).unwrap();
    std::fs::write(
        &shared,
        "# Twice its input.\nfn double(x: Int): Int { x * 2 }\n",
    )
    .unwrap();
    let text = concat!(
        "import double from lib\n",
        "type Shape = trait { fn area(): Int }\n",
        "type Square = { side: Int }\n",
        "impl Shape for Square { fn area(): Int { this.side * this.side } }\n",
        "fn total(s: Shape): Int { s.area() }\n",
        "label = \"😀\"; result = double(21)\n",
        "fn accumulate(): Int {\n",
        "    let mut subtotal = 0\n",
        "    subtotal := subtotal + 1\n",
        "    subtotal\n",
        "}\n",
    );
    std::fs::write(&root, text).unwrap();
    let mut server = Server::start(dir);
    let initialized = server.initialize_semantics();
    for provider in [
        "hoverProvider",
        "definitionProvider",
        "declarationProvider",
        "typeDefinitionProvider",
        "implementationProvider",
        "documentHighlightProvider",
        "inlayHintProvider",
    ] {
        assert_eq!(initialized["capabilities"][provider], true, "{provider}");
    }
    let legend = &initialized["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"];
    assert!(legend.as_array().unwrap().contains(&json!("function")));
    server.open(&root, text);
    let at = |line, character| {
        json!({
            "textDocument": {"uri":uri(&root)}, "position": {"line":line,"character":character}
        })
    };
    let column = "label = \"😀\"; result = ".encode_utf16().count();
    let hover = server.request(2, "textDocument/hover", at(5, column + 2));
    assert_eq!(hover["contents"]["kind"], "markdown");
    let markup = hover["contents"]["value"].as_str().unwrap();
    assert!(markup.contains("fn double(x: Int): Int"), "{markup}");
    assert!(markup.contains("Twice its input."), "{markup}");
    assert_eq!(
        hover["range"]["start"],
        json!({"line":5, "character":column})
    );
    let declared = server.request(3, "textDocument/declaration", at(5, column));
    assert_eq!(declared[0]["uri"], uri(&root));
    assert_eq!(
        declared[0]["range"]["start"],
        json!({"line":0,"character":7})
    );
    let definition = server.request(4, "textDocument/definition", at(5, column));
    assert_eq!(definition[0]["uri"], uri(&shared));
    assert_eq!(
        definition[0]["range"]["start"],
        json!({"line":1,"character":3})
    );
    let type_def = server.request(5, "textDocument/typeDefinition", at(4, 26));
    assert_eq!(type_def[0]["uri"], uri(&root));
    assert_eq!(
        type_def[0]["range"]["start"],
        json!({"line":1,"character":5})
    );
    let impls = server.request(6, "textDocument/implementation", at(4, 28));
    assert_eq!(impls[0]["uri"], uri(&root));
    assert_eq!(impls[0]["range"]["start"]["line"], 3);
    let occurrences = server.request(7, "textDocument/documentHighlight", at(9, 5));
    let kinds: Vec<_> = occurrences
        .as_array()
        .unwrap()
        .iter()
        .map(|item| &item["kind"])
        .collect();
    assert_eq!(kinds, [&json!(3), &json!(3), &json!(2), &json!(2)]);
    let hints = server.request(
        8,
        "textDocument/inlayHint",
        json!({
            "textDocument":{"uri":uri(&root)},
            "range":{"start":{"line":5,"character":0},"end":{"line":6,"character":0}}
        }),
    );
    assert!(
        hints.as_array().unwrap().iter().any(|hint| {
            hint["position"] == json!({"line":5,"character":column - 3}) && hint["label"] == ": Int"
        }),
        "{hints}"
    );
    let tokens = server.request(
        9,
        "textDocument/semanticTokens/full",
        json!({
            "textDocument":{"uri":uri(&root)}
        }),
    );
    let mut line = 0;
    let mut character = 0;
    let mut found = false;
    for token in tokens["data"].as_array().unwrap().chunks_exact(5) {
        let delta_line = token[0].as_u64().unwrap();
        line += delta_line;
        character = token[1].as_u64().unwrap() + if delta_line == 0 { character } else { 0 };
        if line == 5 && character == column as u64 {
            assert_eq!(token[2], 6);
            assert_eq!(legend[token[3].as_u64().unwrap() as usize], "function");
            found = true;
        }
    }
    assert!(found, "{tokens}");
    server.stop(10);
}

#[test]
fn imported_source_names_and_aliases_highlight_separately() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let root = dir.join("mod.gcsl");
    let api = dir.join("lib/api.gcsl");
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&root, "import item as value from lib\nresult = value");
    server.open(&api, "type Box = { n: Int }\nitem = Box{ n = 1 }");
    let at = |character| json!({"textDocument":{"uri":uri(&root)},"position":{"line":0,"character":character}});
    let source = server.request(2, "textDocument/definition", at(8));
    assert_eq!(source[0]["uri"], uri(&api));
    assert_eq!(source[0]["range"]["start"], json!({"line":1,"character":0}));
    assert_eq!(server.request(3, "textDocument/definition", at(16)), source);
    let directory = server.request(4, "textDocument/definition", at(27));
    assert_eq!(directory[0]["uri"], uri(&api));
    assert_eq!(
        directory[0]["range"]["start"],
        json!({"line":0,"character":0})
    );
    let highlights = server.request(5, "textDocument/documentHighlight", at(8));
    assert_eq!(highlights.as_array().unwrap().len(), 1);
    assert_eq!(highlights[0]["kind"], 2);
    let highlights = server.request(6, "textDocument/documentHighlight", at(16));
    assert_eq!(highlights.as_array().unwrap().len(), 2);
    assert_eq!(highlights[0]["kind"], 3);
    assert_eq!(highlights[1]["kind"], 2);
    let symbols = server.request(7, "workspace/symbol", json!({"query":"item"}));
    assert_eq!(symbols.as_array().unwrap().len(), 1);
    assert_eq!(symbols[0]["location"], source[0]);
    assert_eq!(
        server.request(8, "workspace/symbol", json!({"query":"value"})),
        json!([])
    );
    server.stop(9);
}

#[test]
fn type_definition_tracks_unsaved_and_broken_edits_to_imported_values() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let root = dir.join("mod.gcsl");
    let api = dir.join("lib/api.gcsl");
    let original = "type Box = { value: Int }\nitem = Box{ value = 2 }";
    std::fs::create_dir(api.parent().unwrap()).unwrap();
    std::fs::write(&api, original).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&root, "import item from relay\nresult = item");
    server.open(&dir.join("relay/export.gcsl"), "export item from lib");
    server.open(&api, original);
    let at = json!({"textDocument":{"uri":uri(&root)},"position":{"line":1,"character":10}});
    let declaration = server.request(2, "textDocument/declaration", at.clone());
    assert_eq!(declaration[0]["uri"], uri(&root));
    let current = server.request(3, "textDocument/typeDefinition", at.clone());
    assert_eq!(current[0]["uri"], uri(&api));
    assert_eq!(
        current[0]["range"]["start"],
        json!({"line":0,"character":5})
    );
    for (version, text) in [
        (2, "item ="),
        (
            3,
            "# 📦\ntype Parcel = { name: String }\nitem: Parcel | none = none",
        ),
    ] {
        server.notify(
            "textDocument/didChange",
            json!({
                "textDocument":{"uri":uri(&api),"version":version},
                "contentChanges":[{"text":text}]
            }),
        );
        let updated = server.request(version + 2, "textDocument/typeDefinition", at.clone());
        if version == 2 {
            assert_eq!(updated, json!([]));
        } else {
            assert_eq!(updated[0]["uri"], uri(&api));
            assert_eq!(
                updated[0]["range"]["start"],
                json!({"line":1,"character":5})
            );
        }
    }
    server.notify(
        "textDocument/didClose",
        json!({"textDocument":{"uri":uri(&api)}}),
    );
    assert_eq!(
        server.request(6, "textDocument/typeDefinition", at),
        current
    );
    server.stop(7);
}

#[test]
fn a_script_can_follow_an_unused_local_import_during_an_edit() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let script = dir.join("run.gcsls");
    let api = dir.join("lib/api.gcsl");
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&dir.join("mod.gcsl"), "");
    server.open(&api, "version = 1\nitem = 2");
    server.open(
        &script,
        "import lib\nlabel = lib.version\nbox = { import item from lib; field = 1 }",
    );
    let at = json!({"textDocument":{"uri":uri(&script)},"position":{"line":2,"character":16}});
    let target = server.request(2, "textDocument/definition", at.clone());
    assert_eq!(target[0]["uri"], uri(&api));
    assert_eq!(target[0]["range"]["start"], json!({"line":1,"character":0}));
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&script),"version":2},
            "contentChanges":[{"text":"import lib\nlabel = lib.version\nbox = { import item from lib; field = }"}]
        }),
    );
    assert_eq!(server.request(3, "textDocument/definition", at), target);
    server.stop(4);
}

#[test]
fn semantic_requests_use_the_current_unsaved_script() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("tool.gcsls");
    let original = "fn current(): Int { 1 }\ncurrent()\n";
    std::fs::write(&path, original).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, original);
    let params = json!({"textDocument":{"uri":uri(&path)},"position":{"line":1,"character":2}});
    let hover = server.request(2, "textDocument/hover", params.clone());
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("current(): Int")
    );
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&path), "version":2},
            "contentChanges":[{"text":"fn current(): String { \"new\" }\ncurrent()\n"}]
        }),
    );
    let hover = server.request(3, "textDocument/hover", params);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("current(): String")
    );
    assert_eq!(std::fs::read_to_string(path).unwrap(), original);
    server.stop(4);
}

#[test]
fn evaluation_explanations_are_static_opt_in_and_follow_the_overlay() {
    const EXPLAIN: &str = "gcsl2/explainEvaluation";
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = directory.path().join("mod.gcsl");
    // The server has no implementation of check. None is needed.
    let head = "type Error::Three = {}\nextern fn check(n: Int): Bool throws Error::Three\n";
    let before = "label = \"😀\"; value = ";
    let filter = "try [1, 2, 3].filter(check)";
    let original = format!("{head}{before}{filter} catch []\n");
    std::fs::write(&path, &original).unwrap();
    for (hover, hints, encoding) in [
        (false, false, "utf-16"),
        (true, false, "utf-8"),
        (false, true, "utf-16"),
        (true, true, "utf-8"),
    ] {
        let mut server = Server::start(directory.path());
        let mut init = json!({"capabilities": {"general": {"positionEncodings": [encoding]}}});
        if hover || hints {
            init["initializationOptions"] =
                json!({"evaluationHover": hover, "evaluationHints": hints});
        }
        let caps = server.request(1, "initialize", init);
        assert_eq!(
            caps["capabilities"]["experimental"]["gcsl2"]["explainEvaluation"],
            true
        );
        server.notify("initialized", json!({}));
        server.open(&path, &original);
        let start = if encoding == "utf-8" {
            before.len()
        } else {
            before.encode_utf16().count()
        };
        let position = |offset: usize| json!({"line":2, "character":start + offset});
        let at = |offset| json!({"textDocument":{"uri":uri(&path)}, "position":position(offset)});
        let result = server.request(2, EXPLAIN, at(1));
        assert_eq!(
            result["range"],
            json!({"start":position(0), "end":position(3)})
        );
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0]["kind"], "tryList");
        assert_eq!(steps[1]["kind"], "fallibleFilter");
        assert_eq!(
            steps[1]["range"]["start"],
            position(filter.find("filter").unwrap())
        );
        assert!(
            steps[0]["detail"]
                .as_str()
                .unwrap()
                .contains("entire filter")
        );
        let info = server.request(3, "textDocument/hover", at(1));
        if hover {
            assert_eq!(info["range"], result["range"]);
        }
        assert_eq!(
            info["contents"]["value"]
                .as_str()
                .unwrap()
                .contains("entire filter"),
            hover
        );
        let visible = server.request(
            4,
            "textDocument/inlayHint",
            json!({
                "textDocument":{"uri":uri(&path)},
                "range":{"start":position(0), "end":position(4)}
            }),
        );
        let visible = visible.as_array().unwrap();
        assert_eq!(visible.len(), usize::from(hints));
        if hints {
            assert_eq!(visible[0]["position"], position(3));
            assert_eq!(visible[0]["tooltip"], steps[0]["detail"]);
        }
        assert!(
            server
                .request(5, EXPLAIN, at(filter.find('1').unwrap()))
                .is_null()
        );
        server.notify(
            "textDocument/didChange",
            json!({
                "textDocument":{"uri":uri(&path),"version":2},
                "contentChanges":[{"text":format!("{head}{before}{filter}.first() catch none\n")}]
            }),
        );
        let result = server.request(6, EXPLAIN, at(1));
        let steps = result["steps"].as_array().unwrap();
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0]["kind"], "try");
        assert_eq!(steps[1]["kind"], "first");
        assert_eq!(steps[2]["kind"], "fallibleFilter");
        assert!(
            steps[2]["detail"]
                .as_str()
                .unwrap()
                .contains("enough matches")
        );
        server.stop(7);
    }
}

#[test]
fn evaluation_explains_parallel_and_defer_without_calling_the_host() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = directory.path().join("mod.gcsl");
    let text = "extern fn write() -> {}\ndefer write()\nresults = parallel { write(); x = 1 }\n";
    std::fs::write(&path, text).unwrap();
    let mut server = Server::start(directory.path());
    server.request(
        1,
        "initialize",
        json!({
            "capabilities": {},
            "initializationOptions": {"evaluationHints": true, "evaluationHover": true}
        }),
    );
    server.notify("initialized", json!({}));
    server.open(&path, text);
    let request = |line, character| {
        json!({
            "textDocument":{"uri":uri(&path)}, "position":{"line":line,"character":character}
        })
    };
    let keyword = "gcsl2/explainEvaluation";
    let deferred = server.request(2, keyword, request(1, 2));
    assert_eq!(deferred["steps"][0]["kind"], "defer");
    assert_eq!(deferred["steps"][1]["kind"], "ordered");
    let parallel = server.request(3, keyword, request(2, 12));
    assert_eq!(parallel["steps"][0]["kind"], "parallel");
    let hints = server.request(
        4,
        "textDocument/inlayHint",
        json!({
            "textDocument":{"uri":uri(&path)},
            "range":{"start":{"line":1,"character":0}, "end":{"line":3,"character":0}}
        }),
    );
    let labels = hints
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|hint| hint["label"].as_str())
        .collect::<Vec<_>>();
    assert!(labels.contains(&"[on exit]"), "{hints}");
    assert!(labels.contains(&"[wait for branches]"), "{hints}");
    let hover = server.request(5, "textDocument/hover", request(1, 2));
    assert!(
        hover["contents"]["value"]
            .as_str()
            .is_some_and(|text| text.contains("registers cleanup")),
        "{hover}"
    );
    server.stop(6);
}

#[test]
fn hover_on_a_write_shows_the_type_given_by_that_assignment() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("tool.gcsls");
    let text = concat!(
        "let mut subtotal = 0\n",
        "subtotal := subtotal + 1\n",
        "subtotal += 1\n",
        "let mut state = 1\n",
        "state := \"ready\"\n",
        "state\n",
    );
    std::fs::write(&path, text).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, text);
    let cases = [
        (1, 0, "subtotal: Int"),
        (1, 12, "subtotal: 0"),
        (2, 0, "subtotal: Int"),
        (4, 0, "state: \"ready\""),
        (5, 0, "state: \"ready\""),
    ];
    for (index, (line, character, expected)) in cases.into_iter().enumerate() {
        let hover = server.request(
            2 + index as i32,
            "textDocument/hover",
            json!({
                "textDocument":{"uri":uri(&path)}, "position":{"line":line,"character":character}
            }),
        );
        let value = hover["contents"]["value"].as_str().unwrap();
        assert_eq!(value.lines().nth(1), Some(expected), "{line}:{character}");
    }
    server.stop(7);
}

#[test]
fn a_malformed_buffer_does_not_stop_editor_requests() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("tool.gcsls");
    std::fs::write(&path, "(]=>").unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, "(]=>");
    let document = json!({"textDocument":{"uri":uri(&path)}});
    let position = json!({"textDocument":{"uri":uri(&path)},"position":{"line":0,"character":0}});
    // A recoverable syntax error in the current core can also panic.
    // Either way the request must get a response and the connection stays open.
    server.response(2, "textDocument/documentSymbol", document);
    server.response(3, "textDocument/hover", position.clone());
    server.response(4, "workspace/symbol", json!({"query":"current"}));
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&path), "version":2},
            "contentChanges":[{"text":"fn current(): Int { 1 }\ncurrent()\n"}]
        }),
    );
    let mut position = position;
    position["position"]["line"] = json!(1);
    let hover = server.request(5, "textDocument/hover", position);
    assert!(
        hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("current(): Int")
    );
    server.stop(6);
}

#[test]
fn hover_and_signature_help_show_quoted_names_and_their_own_documentation() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let text = concat!(
        "# Look up a version.\n",
        "fn `my tools`.`read.1`(`build id`: Int): Int { `build id` }\n",
        "result = `my tools`.`read.1`(42)\n",
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\n",
        "# Test a build.\n",
        "test `check build`() { 1 }\n",
        "checked = test@`check build`()",
    );
    std::fs::write(&path, text).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, text);
    let at = |line, character| {
        json!({
            "textDocument":{"uri":uri(&path)},
            "position":{"line":line,"character":character},
        })
    };
    let label = "fn `my tools`.`read.1`(`build id`: Int): Int";
    let hover = server.request(2, "textDocument/hover", at(2, 22));
    let markup = hover["contents"]["value"].as_str().unwrap();
    assert!(
        markup.contains(label) && markup.ends_with("Look up a version."),
        "{markup}"
    );
    let help = server.request(3, "textDocument/signatureHelp", at(2, 30));
    let signature = &help["signatures"][0];
    assert_eq!(signature["label"], label);
    assert_eq!(signature["documentation"], "Look up a version.");
    assert_eq!(signature["parameters"][0]["label"], "`build id`: Int");
    let hover = server.request(4, "textDocument/hover", at(6, 18));
    let markup = hover["contents"]["value"].as_str().unwrap();
    assert!(
        markup.contains("test `check build`()") && markup.ends_with("Test a build."),
        "{markup}"
    );
    server.stop(5);
}

#[test]
fn a_kinded_call_has_two_targets_and_completes_just_the_definition_name() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let declarations = concat!(
        "# Run a test.\n",
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\n",
        "property slow()\n",
        "# Boot a machine.\n",
        "#[slow] test boots(port: Int) { port }\n",
    );
    let text = format!("{declarations}result = test@boots(42)");
    std::fs::write(&path, &text).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, &text);
    let at = |column| {
        json!({
            "textDocument":{"uri":uri(&path)},
            "position":{"line":5,"character":column},
        })
    };
    let kind = server.request(2, "textDocument/hover", at(10));
    let hover = kind["contents"]["value"].as_str().unwrap();
    assert!(
        hover.contains("defkind test<R>") && hover.contains("Run a test."),
        "{hover}"
    );
    let function = server.request(3, "textDocument/hover", at(16));
    let hover = function["contents"]["value"].as_str().unwrap();
    assert!(
        hover.contains("#[slow]\ntest boots(port: Int)") && hover.contains("Boot a machine."),
        "{hover}"
    );
    let kind = server.request(4, "textDocument/definition", at(10));
    assert_eq!(kind[0]["range"]["start"], json!({"line":1,"character":8}));
    let boots = server.request(5, "textDocument/definition", at(16));
    assert_eq!(boots[0]["range"]["start"], json!({"line":4,"character":13}));
    let help = server.request(6, "textDocument/signatureHelp", at(20));
    assert_eq!(help["activeParameter"], 0);
    assert_eq!(help["signatures"][0]["parameters"][0]["label"], "port: Int");
    for (id, suffix, expected) in [(7, "test@bo", "boots"), (8, "tes", "test@boots")] {
        server.notify(
            "textDocument/didChange",
            json!({
                "textDocument":{"uri":uri(&path),"version":id},
                "contentChanges":[{"text":format!("{declarations}result = {suffix}")}]
            }),
        );
        let complete = server.request(id, "textDocument/completion", at(9 + suffix.len() as i32));
        let item = complete["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == expected)
            .expect("the definition");
        assert_eq!(item["textEdit"]["newText"], expected);
    }
    server.stop(9);
}

#[test]
fn property_hover_and_signature_help_use_the_written_declaration() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let text = concat!(
        "# Select a group.\n",
        "property repeated tag(group: String = \"all\")\n",
        "# Boots a system.\n",
        "#[tag(\"boot\")] fn boots() { 1 }\n",
        "result = boots()\n",
    );
    std::fs::write(&path, text).unwrap();
    let mut server = Server::start(dir);
    let initialized = server.initialize_semantics();
    let triggers = initialized["capabilities"]["completionProvider"]["triggerCharacters"]
        .as_array()
        .unwrap();
    for trigger in ["[", "@"] {
        assert!(triggers.contains(&json!(trigger)));
    }
    server.open(&path, text);
    let at = |line, character| {
        json!({
            "textDocument":{"uri":uri(&path)},
            "position":{"line":line,"character":character},
        })
    };
    let tag = server.request(2, "textDocument/hover", at(3, 3));
    let label = r#"property repeated tag(group: String = "all")"#;
    let hover = tag["contents"]["value"].as_str().unwrap();
    assert!(
        hover.contains(label) && hover.contains("Select a group."),
        "{hover}"
    );
    let help = server.request(3, "textDocument/signatureHelp", at(3, 6));
    assert_eq!(help["signatures"][0]["label"], label);
    assert_eq!(help["activeParameter"], 0);
    let boots = server.request(4, "textDocument/hover", at(4, 11));
    let hover = boots["contents"]["value"].as_str().unwrap();
    assert!(
        hover.contains("#[tag(\"boot\")]\nfn boots()") && hover.contains("Boots a system."),
        "{hover}"
    );
    let complete = server.request(5, "textDocument/completion", at(3, 2));
    assert_eq!(complete["items"][0]["label"], "tag");
    server.stop(6);
}

#[test]
fn signature_help_follows_positional_and_named_arguments_in_unsaved_calls() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let library = dir.join("lib");
    std::fs::create_dir(&library).unwrap();
    std::fs::write(
        library.join("bounds.gcsl"),
        "# Bounds a reading.\nfn clamp(value: Int, low: Int, high: Int, scale: Int = 1): Int { (value + low + high) * scale }\n",
    ).unwrap();
    let import = "import clamp from lib\n";
    let pending = "label = \"😀\"; result = clamp(12, 0, ";
    let original = format!("{import}{pending}");
    std::fs::write(&path, &original).unwrap();
    let mut server = Server::start(dir);
    let initialized = server.initialize_semantics();
    let provider = &initialized["capabilities"]["signatureHelpProvider"];
    assert_eq!(provider["triggerCharacters"], json!(["(", ","]));
    assert_eq!(provider["retriggerCharacters"], json!([")", "="]));
    server.open(&path, &original);

    let signature = |server: &mut Server, id, prefix: &str| {
        server.request(
            id,
            "textDocument/signatureHelp",
            json!({
                "textDocument": {"uri":uri(&path)},
                "position": {"line":1, "character":prefix.encode_utf16().count()},
                "context": {"triggerKind":2, "triggerCharacter":",", "isRetrigger":true}
            }),
        )
    };
    let help = signature(&mut server, 2, pending);
    assert_eq!(help["activeParameter"], 2);
    assert_eq!(help["signatures"][0]["parameters"][2]["label"], "high: Int");
    assert_eq!(help["signatures"][0]["documentation"], "Bounds a reading.");
    assert_eq!(
        help["signatures"][0]["label"],
        "fn clamp(value: Int, low: Int, high: Int, scale: Int = 1): Int"
    );

    let named = format!("{pending}20, scale = ");
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&path), "version":2},
            "contentChanges":[{"text":format!("{import}{named}")}]
        }),
    );
    let help = signature(&mut server, 3, &named);
    assert_eq!(help["activeParameter"], 3);
    assert_eq!(
        help["signatures"][0]["parameters"][3]["label"],
        "scale: Int = 1"
    );

    let complete = format!("{named}2, )");
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&path), "version":3},
            "contentChanges":[{"text":format!("{import}{complete}")}]
        }),
    );
    let gap = signature(&mut server, 4, complete.strip_suffix(')').unwrap());
    assert!(gap["signatures"][0]["label"].is_string());
    assert!(gap.get("activeParameter").is_none());
    assert!(gap["signatures"][0].get("parameters").is_none());
    assert_eq!(signature(&mut server, 5, &complete), Value::Null);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    server.stop(6);
}

#[test]
fn signature_help_uses_inferred_type_arguments() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let text = "fn first<T>(xs: List<T>): T { xs[0] }\nresult = first([1, 2])\n";
    std::fs::write(&path, text).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, text);
    let help = server.request(
        2,
        "textDocument/signatureHelp",
        json!({
            "textDocument":{"uri":uri(&path)}, "position":{"line":1,"character":15}
        }),
    );
    assert_eq!(help["activeParameter"], 0);
    assert_eq!(
        help["signatures"][0]["parameters"][0]["label"],
        "xs: List<1 | 2>"
    );
    assert_eq!(
        help["signatures"][0]["label"],
        "fn first(xs: List<1 | 2>): 1 | 2 throws Error::IndexOutOfRange"
    );
    server.stop(3);
}

#[test]
fn go_to_definition_offers_every_source_of_a_plain_object_field() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let text = concat!(
        "let pkg = { name = \"zlib\"; jobs = 4 }\n",
        "shown = pkg.name\n",
        "both = if pkg.jobs > 2 {\n",
        "    { name = \"a\" }\n",
        "} else {\n",
        "    { name = \"b\" }\n",
        "}\n",
        "picked = both.name\n",
    );
    std::fs::write(&path, text).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, text);
    let position = |line, character| {
        json!({
            "textDocument":{"uri":uri(&path)}, "position":{"line":line,"character":character}
        })
    };
    let direct = server.request(2, "textDocument/definition", position(1, 12));
    assert_eq!(direct.as_array().unwrap().len(), 1);
    assert_eq!(
        direct[0]["range"]["start"],
        json!({"line":0,"character":12})
    );
    let choices = server.request(3, "textDocument/definition", position(7, 14));
    assert_eq!(choices.as_array().unwrap().len(), 2);
    assert_eq!(choices[0]["uri"], uri(&path));
    assert_eq!(choices[1]["uri"], uri(&path));
    assert_eq!(
        choices[0]["range"]["start"],
        json!({"line":3,"character":6})
    );
    assert_eq!(
        choices[1]["range"]["start"],
        json!({"line":5,"character":6})
    );
    server.stop(4);
}

#[test]
fn definitions_keep_source_order_across_many_imported_rows() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let lib = dir.join("lib");
    std::fs::create_dir(&lib).unwrap();
    std::fs::write(dir.join("mod.gcsl"), "").unwrap();
    let source = lib.join("data.gcsl");
    let rows = (0..40)
        .map(|n| format!("{{ tag = \"📦\"; value = {n} }}"))
        .collect::<Vec<_>>()
        .join(",\r\n");
    std::fs::write(&source, format!("xs = [\r\n{rows}\r\n]")).unwrap();
    let path = dir.join("app.gcsls");
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, "import lib\nlet i: Int = 0\nlib.xs[i].value");
    let locations = server.request(
        2,
        "textDocument/definition",
        json!({"textDocument":{"uri":uri(&path)}, "position":{"line":2,"character":11}}),
    );
    let locations = locations.as_array().unwrap();
    assert_eq!(locations.len(), 40);
    let column = "{ tag = \"📦\"; ".encode_utf16().count();
    for (index, location) in locations.iter().enumerate() {
        assert_eq!(location["uri"], uri(&source));
        assert_eq!(
            location["range"]["start"],
            json!({"line":index+1,"character":column})
        );
    }
    server.stop(3);
}

#[test]
fn completion_uses_the_current_scope_and_keeps_the_rest_of_the_file() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let definitions = concat!(
        "type Size = { width: Int; height: Int }\n",
        "impl Size { fn area(): Int { this.width * this.height } }\n",
        "fn area(s: Size, scale: Int = 1): Int { s.area() * scale }\n",
    );
    let member = "    let label = \"😀\"; let n = s.wi";
    let body = |line| {
        format!(
            "{definitions}fn test(s: Size): Int {{\n{line}\n    1\n}}\nfn later(): Int {{ 2 }}\n"
        )
    };
    let text = body(member);
    std::fs::write(&path, &text).unwrap();
    let mut server = Server::start(dir);
    let initialized = server.initialize_semantics();
    assert!(
        initialized["capabilities"]["completionProvider"]["triggerCharacters"]
            .as_array()
            .unwrap()
            .contains(&json!("."))
    );
    server.open(&path, &text);
    let complete = |server: &mut Server, id, prefix: &str| {
        server.request(
            id,
            "textDocument/completion",
            json!({
                "textDocument":{"uri":uri(&path)},
                "position":{"line":4,"character":prefix.encode_utf16().count()}
            }),
        )
    };
    let items = complete(&mut server, 2, member);
    let items = items["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["label"], "width");
    assert_eq!(items[0]["detail"], "Int");
    let column = member.encode_utf16().count();
    assert_eq!(
        items[0]["textEdit"],
        json!({
            "range":{"start":{"line":4,"character":column - 2},"end":{"line":4,"character":column}},
            "newText":"width"
        })
    );
    let line = "    area(s, sc";
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&path),"version":2},
            "contentChanges":[{"text":body(line)}]
        }),
    );
    let items = complete(&mut server, 3, line);
    assert_eq!(items["items"][0]["label"], "scale =");
    assert_eq!(items["items"][0]["textEdit"]["newText"], "scale = ");
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&path),"version":3},
            "contentChanges":[{"text":body("    area(s, sc = 2)")}]
        }),
    );
    let items = complete(&mut server, 4, line);
    assert_eq!(items["items"][0]["label"], "scale =");
    assert_eq!(items["items"][0]["textEdit"]["newText"], "scale");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    server.stop(5);
}

#[test]
fn completion_keeps_late_exact_matches_and_counts_only_visible_names() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, "");
    // The folded matches come first in source order. A parameter shadows
    // item000 and the only exact match comes after all the prefix matches.
    for (id, folded, lower) in [(2, 256, 256), (3, 99, 100), (4, 100, 100)] {
        let mut text = String::new();
        for (prefix, count) in [("ITEM", folded), ("item", lower)] {
            for i in 0..count {
                text.push_str(&format!("{prefix}{i:03} = {i}\n"));
            }
        }
        text.push_str("item = true\nfn f(item000: String) { item }");
        server.notify(
            "textDocument/didChange",
            json!({
                "textDocument":{"uri":uri(&path),"version":id},
                "contentChanges":[{"text":text}]
            }),
        );
        let response = server.request(
            id,
            "textDocument/completion",
            json!({
                "textDocument":{"uri":uri(&path)},
                "position":{"line":folded+lower+1,"character":"fn f(item000: String) { item".len()}
            }),
        );
        let items = response["items"].as_array().unwrap();
        assert_eq!(response["isIncomplete"], folded + lower + 1 > 200);
        assert_eq!(items.len(), 200);
        assert_eq!(items[0]["label"], "item");
        assert_eq!(items[1]["detail"], "String");
        for (index, item) in items.iter().skip(1).enumerate() {
            let expected = if index < lower {
                format!("item{index:03}")
            } else {
                format!("ITEM{:03}", index - lower)
            };
            assert_eq!(item["label"], expected);
        }
    }
    server.stop(5);
}

#[test]
fn enum_case_completion_tracks_edits_to_an_imported_family() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let root = dir.join("mod.gcsl");
    let shapes = dir.join("lib/shapes.gcsl");
    let source = "import lib as api\ntype Shape = enum\ntype Shape::Local = Int\nfn f(x: api.Shape) { match x { ";
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&root, &format!("{source} }} }}"));
    server.open(&shapes, "type Shape = enum\ntype Shape::One = Int");
    let position = json!({"line":3, "character":source.lines().last().unwrap().len()});
    for (version, member, expected) in [
        (1, None, vec!["api.Shape::One =>", "else =>"]),
        (2, Some(""), vec!["else =>"]),
        (
            3,
            Some("type Shape::`if` = Int"),
            vec!["api.Shape::`if` =>", "else =>"],
        ),
    ] {
        if let Some(member) = member {
            server.notify(
                "textDocument/didChange",
                json!({
                    "textDocument":{"uri":uri(&shapes), "version":version},
                    "contentChanges":[{"text":format!("type Shape = enum\n{member}")}]
                }),
            );
        }
        let result = server.request(
            version + 1,
            "textDocument/completion",
            json!({"textDocument":{"uri":uri(&root)}, "position":position}),
        );
        let labels: Vec<_> = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["label"].as_str().unwrap())
            .collect();
        assert_eq!(labels, expected);
    }
    server.stop(5);
}

#[test]
fn completion_replaces_one_name_and_keeps_existing_separators() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    std::fs::create_dir(dir.join("lib")).unwrap();
    std::fs::write(
        dir.join("lib/api.gcsl"),
        concat!(
            "defkind check<R>(_name: String, body: () -> R) -> R { body() }\n",
            "check boots() { 1 }\n",
            "check dev.build() { 2 }\n"
        ),
    )
    .unwrap();
    let definitions = concat!(
        "fn get(): Int { 1 }\n",
        "fn area(scale: Int): Int { scale }\n",
        "fn named(`a 😀 id`: Int): Int { `a 😀 id` }\n",
        "type Build = { scale: Int }\n",
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\n",
        "test dev.peios.build() { 1 }\n",
        "type Status = enum\n",
        "type Status::Done = { n: Int }\n",
        "type `if` = enum\n",
        "type `if`::`a 😀 id` = { n: Int }\n",
    );
    std::fs::write(&path, definitions).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, definitions);
    let line = definitions.lines().count();
    let mut id = 1;
    // Each edit must replace precisely the middle fragment (‸ marks
    // the cursor). Comments, operators and nested expressions survive.
    for (before, token, after, label, replacement) in [
        ("x = area(", "ge‸t", "())", "get", "get"),
        ("x = area(", "sc‸ale", " = get())", "scale =", "scale"),
        (
            "x = area(",
            "sc‸",
            "\t# size\n = get())",
            "scale =",
            "scale",
        ),
        ("x = area(", "sc‸ale", ")", "scale =", "scale = "),
        ("x = area(", "`sc‸", " = get())", "scale =", "scale"),
        (
            "x = named(",
            "`a 😀‸ id`",
            " = get())",
            "`a 😀 id` =",
            "`a 😀 id`",
        ),
        (
            "x = named(",
            "`a 😀‸`",
            " = get())",
            "`a 😀 id` =",
            "`a 😀 id`",
        ),
        ("x: Build = { ", "sc‸ale", " = get() }", "scale =", "scale"),
        (
            "fn run(x: Int | String): Int { match x { ",
            "St‸ub",
            " # size\n => 1; Int => 2 } }",
            "String =>",
            "String",
        ),
        (
            "x = test@",
            "dev.pe‸ios.build",
            "()",
            "dev.peios.build",
            "dev.peios.build",
        ),
        (
            "x = test@",
            "dev.peios.‸",
            " # choose",
            "dev.peios.build",
            "dev.peios.build",
        ),
        (
            "import lib; x = lib.check@",
            "dev.‸",
            "",
            "dev.build",
            "dev.build",
        ),
        (
            "import lib; x = lib.",
            "ch‸eck@boots",
            "()",
            "check@dev.build",
            "check@dev.build",
        ),
        ("extern \"", "ho‸st", "\" fn demo(): Int", "host", "host"),
        ("x = ", "te‸st", "@dev.peios.build()", "test", "test"),
        (
            "x = ",
            "te‸st@other",
            "()",
            "test@dev.peios.build",
            "test@dev.peios.build",
        ),
        (
            "fn run(x: Status): Int { match x { ",
            "Sta‸tus::Won",
            " => 1 } }",
            "Status::Done =>",
            "Status::Done",
        ),
        (
            "fn run(x: Status): Int { match x { ",
            "Sta‸tus::",
            " => 1 } }",
            "Status::Done =>",
            "Status::Done",
        ),
        (
            "fn run(x: `if`): Int { match x { ",
            "`i‸f`::Won",
            " => 1 } }",
            "`if`::`a 😀 id` =>",
            "`if`::`a 😀 id`",
        ),
        (
            "import check@",
            "de‸v",
            " from lib",
            "`dev.build`",
            "`dev.build`",
        ),
        ("import check@", "‸boots", " from lib", "boots", "boots"),
        (
            "import ",
            "ch‸eck@boots",
            " from lib",
            "check@`dev.build`",
            "check@`dev.build`",
        ),
    ] {
        id += 1;
        let (left, right) = token.split_once('‸').unwrap();
        let text = format!("{definitions}{before}{left}{right}{after}");
        server.notify(
            "textDocument/didChange",
            json!({
                "textDocument":{"uri":uri(&path), "version":id},
                "contentChanges":[{"text":text}]
            }),
        );
        let start = before.encode_utf16().count();
        let cursor = start + left.encode_utf16().count();
        let end = cursor + right.encode_utf16().count();
        let result = server.request(
            id,
            "textDocument/completion",
            json!({
                "textDocument":{"uri":uri(&path)}, "position":{"line":line,"character":cursor}
            }),
        );
        let item = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["label"] == label)
            .unwrap_or_else(|| panic!("missing {label} for {before}{token}{after}: {result}"));
        if label.starts_with("`if`::") {
            assert_eq!(item["filterText"], replacement);
        }
        assert_eq!(
            item["textEdit"],
            json!({
                "newText":replacement,
                "range":{"start":{"line":line,"character":start}, "end":{"line":line,"character":end}}
            }),
            "{before}{token}{after}"
        );
    }
    server.stop(id + 1);
}

#[test]
fn completing_a_dot_in_a_kinded_name_preserves_the_chosen_meaning() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let definitions = concat!(
        "defkind test<R>(_name: String, body: () -> R) -> R { body() }\n",
        "test tools() { 1 }\n",
        "test tools.fast() { 2 }\n",
        "test `wide key`.slow() { 3 }\n",
        "type Toolchain = enum { [String]: String }\n",
        "type Toolchain::C = { cc: String }\n",
        "defkind Toolchain<T: Toolchain>(_name: String, _member: Type<T>, body: Thunk<Int>): Int { body() }\n",
        "let suite = { Toolchain::C gcc() { 1 } }\n",
    );
    for snippets in [false, true] {
        let mut server = Server::start(dir);
        server.request(
            1,
            "initialize",
            json!({"capabilities":{
                "textDocument":{"completion":{"completionItem":{"snippetSupport":snippets}}}
            }}),
        );
        server.notify("initialized", json!({}));
        server.open(&path, definitions);
        let mut applied = String::from(definitions);
        let mut id = 1;
        for (line, label, expected) in [
            ("a = test@tools.", "tools.fast", "a = test@tools.fast"),
            (
                "b = test@tools.fast.",
                "debugString",
                "b = test@tools.fast. debugString",
            ),
            (
                "c = test@tools. ",
                "debugString",
                "c = test@tools. debugString",
            ),
            (
                "d = (test@tools).",
                "debugString",
                "d = (test@tools).debugString",
            ),
            (
                "e = test@`wide key`.",
                "`wide key.slow`",
                "e = test@`wide key.slow`",
            ),
            (
                "f = suite.",
                "`Toolchain::C`@gcc",
                "f = suite.`Toolchain::C`@gcc",
            ),
        ] {
            id += 1;
            server.notify(
                "textDocument/didChange",
                json!({
                    "textDocument":{"uri":uri(&path),"version":id},
                    "contentChanges":[{"text":format!("{definitions}{line}")}]
                }),
            );
            let menu = server.request(
                id,
                "textDocument/completion",
                json!({
                    "textDocument":{"uri":uri(&path)},
                    "position":{"line":definitions.lines().count(),"character":line.len()}
                }),
            );
            let item = menu["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["label"] == label)
                .unwrap_or_else(|| panic!("missing {label} at {line}: {menu}"));
            let edit = &item["textEdit"];
            let start = edit["range"]["start"]["character"].as_u64().unwrap() as usize;
            let end = edit["range"]["end"]["character"].as_u64().unwrap() as usize;
            let mut result = line.to_owned();
            result.replace_range(start..end, edit["newText"].as_str().unwrap());
            assert_eq!(result, expected);
            applied.push_str(&format!("{result}()\n"));
        }
        server.stop(id + 1);
        std::fs::write(&path, applied).unwrap();
        let checked = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .args(["check", "--color", "never", "."])
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            checked.status.success(),
            "{}",
            String::from_utf8_lossy(&checked.stderr)
        );
    }
}

#[test]
fn completion_inserts_string_choices_and_follows_open_union_edits() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let library = dir.join("options.gcsl");
    let options = r#"fn compile(mode: "debug" | "release" | String): String { mode }
fn closed(mode: "fast" | "slow" | "a{{b}}"): String { mode }
"#;
    let source = r#"first = compile()
second = compile("rex")
third = closed(mode = "")
fourth = compile(de)
fifth = closed("a")
sixth = compile("custom")
seventh = compile("de"#;
    std::fs::write(&path, source).unwrap();
    std::fs::write(&library, options).unwrap();
    let mut server = Server::start(dir);
    let initialized = server.initialize_semantics();
    assert!(
        initialized["capabilities"]["completionProvider"]["triggerCharacters"]
            .as_array()
            .unwrap()
            .contains(&json!("\""))
    );
    server.open(&path, source);
    server.open(&library, options);
    let complete = |server: &mut Server, id, line, prefix: &str| {
        server.request(
            id,
            "textDocument/completion",
            json!({
                "textDocument":{"uri":uri(&path)},
                "position":{"line":line,"character":prefix.encode_utf16().count()}
            }),
        )["items"]
            .as_array()
            .unwrap()
            .clone()
    };
    let literals = |items: &[Value]| {
        items
            .iter()
            .filter(|item| item["kind"] == 12)
            .map(|item| item["label"].clone())
            .collect::<Vec<_>>()
    };
    let empty = complete(&mut server, 2, 0, "first = compile(");
    assert_eq!(literals(&empty), [json!("\"debug\""), json!("\"release\"")]);
    assert!(empty.iter().any(|item| item["label"] == "mode ="));
    let prefix = "second = compile(\"re";
    let partial = complete(&mut server, 3, 1, prefix);
    assert_eq!(partial.len(), 1);
    assert_eq!(
        partial[0]["textEdit"],
        json!({
            "newText":"\"release\"",
            "range":{"start":{"line":1,"character":prefix.len() - 3},
                     "end":{"line":1,"character":prefix.len() + 2}}
        })
    );
    let named = complete(&mut server, 4, 2, "third = closed(mode = \"");
    assert_eq!(
        literals(&named),
        [json!("\"fast\""), json!("\"slow\""), json!("\"a{{b}}\"")]
    );
    let bare = complete(&mut server, 5, 3, "fourth = compile(de");
    assert_eq!(bare[0]["textEdit"]["newText"], "\"debug\"");
    assert_eq!(bare[0]["filterText"], "debug");
    let escaped = complete(&mut server, 6, 4, "fifth = closed(\"a");
    assert_eq!(escaped[0]["textEdit"]["newText"], "\"a{{b}}\"");
    assert!(complete(&mut server, 7, 5, "sixth = compile(\"cust").is_empty());
    let unfinished = complete(&mut server, 8, 6, "seventh = compile(\"de");
    assert_eq!(unfinished[0]["textEdit"]["newText"], "\"debug\"");

    // The accepted set of strings is unchanged, but the suggestions
    // at every call must follow the unsaved edit to the declaration.
    server.notify(
        "textDocument/didChange",
        json!({
            "textDocument":{"uri":uri(&library),"version":2},
            "contentChanges":[{"text":options.replace("debug", "trace")}]
        }),
    );
    let changed = complete(&mut server, 9, 0, "first = compile(");
    assert_eq!(
        literals(&changed),
        [json!("\"trace\""), json!("\"release\"")]
    );
    server.stop(10);
}

#[test]
fn keywords_and_snippets_share_the_list_with_visible_names() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("tool.gcsls");
    let text = "let maximum = 10\nma\n# ma\ndef\nlet work = par\nlet ordinary = def\n";
    std::fs::write(&path, text).unwrap();
    for snippets in [true, false] {
        let mut server = Server::start(dir);
        server.request(
            1,
            "initialize",
            json!({"capabilities":{
                "textDocument":{"completion":{"completionItem":{"snippetSupport":snippets}}}
            }}),
        );
        server.notify("initialized", json!({}));
        server.open(&path, text);
        let mut params = json!({
            "textDocument":{"uri":uri(&path)}, "position":{"line":1,"character":2}
        });
        let all = server.request(2, "textDocument/completion", params.clone());
        assert_eq!(all["items"][0]["label"], "maximum", "{all}");
        let template = all["items"].as_array().unwrap()[1..]
            .iter()
            .find(|item| item["label"] == "match")
            .expect("the match suggestion follows the scoped name");
        if snippets {
            assert_eq!(template["insertTextFormat"], 2);
            assert_eq!(
                template["textEdit"]["newText"],
                "match ${1:value} { ${2:else} => ${3:none} }$0"
            );
        } else {
            assert_eq!(template["insertTextFormat"], Value::Null);
            assert_eq!(template["textEdit"]["newText"], "match");
        }
        params["position"] = json!({"line":2,"character":4});
        assert_eq!(
            server.request(3, "textDocument/completion", params)["items"],
            json!([])
        );
        for (request, line, character, label, template) in [
            (4, 3, 3, "defer", "defer ${1:cleanup}($2)$0"),
            (
                5,
                4,
                14,
                "parallel",
                "parallel { ${1:name} = ${2:value} }$0",
            ),
        ] {
            let found = server.request(request, "textDocument/completion", json!({
                "textDocument":{"uri":uri(&path)}, "position":{"line":line, "character":character}
            }));
            let item = found["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["label"] == label)
                .unwrap_or_else(|| panic!("missing {label}: {found}"));
            assert_eq!(
                item["textEdit"]["newText"],
                if snippets { template } else { label }
            );
        }
        let found = server.request(
            6,
            "textDocument/completion",
            json!({
                "textDocument":{"uri":uri(&path)}, "position":{"line":5,"character":18}
            }),
        );
        assert!(
            found["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|item| item["label"] != "defer")
        );
        server.stop(7);
    }
}

#[test]
fn completion_inserts_keywords_and_explains_members_from_the_current_core() {
    let directory = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let dir = directory.path();
    let path = dir.join("mod.gcsl");
    let text = concat!(
        "type Size = { width: Int }\n",
        "impl Size {\n",
        "    static example = Size{ width = 5 }\n",
        "    fn dimension(): Int { thi.width }\n",
        "}\n",
        "let o = { keys = 1 }\n",
        "let member = o.ke\n",
        "let method = Size.di\n",
        "let sample = Size.ex\n",
        "let printer = pri\n",
        "let failed = ab\n",
        "let thrown = thro\n",
    );
    std::fs::write(&path, text).unwrap();
    let mut server = Server::start(dir);
    server.initialize_semantics();
    server.open(&path, text);
    let prefix_at = |line, prefix: &str| {
        json!({
            "textDocument":{"uri":uri(&path)},
            "position":{"line":line,"character":prefix.len()}
        })
    };
    for (id, line, prefix, label, kind) in [
        (2, 3, "    fn dimension(): Int { thi", "this", 6),
        (3, 7, "let method = Size.di", "dimension", 2),
        (4, 8, "let sample = Size.ex", "example", 5),
        (5, 9, "let printer = pri", "print", 3),
        (6, 10, "let failed = ab", "abort", 14),
        (7, 11, "let thrown = thro", "throw", 14),
    ] {
        let result = server.request(id, "textDocument/completion", prefix_at(line, prefix));
        let matching: Vec<_> = result["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|item| item["label"] == label)
            .collect();
        assert_eq!(matching.len(), 1, "expected {label} in {result}");
        assert_eq!(matching[0]["textEdit"]["newText"], label, "{result}");
        assert_eq!(matching[0]["kind"], kind, "{result}");
    }
    let result = server.request(
        8,
        "textDocument/completion",
        prefix_at(6, "let member = o.ke"),
    );
    let field = &result["items"][0];
    assert_eq!(field["label"], "keys", "{result}");
    assert_eq!(field["textEdit"]["newText"], "keys", "{result}");
    assert_eq!(field["kind"], 5, "{result}");
    assert!(
        field["detail"]
            .as_str()
            .unwrap()
            .contains("hides method Object.keys"),
        "{field}"
    );
    server.stop(9);
}

struct Server {
    child: Child,
    stdin: ChildStdin,
    messages: Receiver<Message>,
}

impl Server {
    fn start(dir: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_gcsl2"))
            .arg("lsp")
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap());
        let (messages, receiver) = channel();
        std::thread::spawn(move || {
            while let Some(message) = Message::read(&mut stdout).unwrap() {
                if messages.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            child,
            stdin,
            messages: receiver,
        }
    }

    fn receive(&self) -> Message {
        self.messages.recv_timeout(Duration::from_secs(10)).unwrap()
    }

    fn send(&mut self, message: Message) {
        message.write(&mut self.stdin).unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(Notification::new(method.to_owned(), params).into());
    }

    fn request(&mut self, id: i32, method: &str, params: Value) -> Value {
        self.response(id, method, params).response_result.unwrap()
    }

    fn response(&mut self, id: i32, method: &str, params: Value) -> Response {
        self.send(Request::new(id.into(), method.to_owned(), params).into());
        loop {
            if let Message::Response(response) = self.receive()
                && response.id == id.into()
            {
                return response;
            }
        }
    }

    fn start_watching(dir: &Path) -> Self {
        let mut server = Self::start(dir);
        server.request(
            1,
            "initialize",
            json!({
                "capabilities": {"workspace":{"didChangeWatchedFiles":{"dynamicRegistration":true}}}
            }),
        );
        server.notify("initialized", json!({}));
        let Message::Request(watch) = server.receive() else {
            panic!("missing watch request")
        };
        server.send(Response::new_ok(watch.id, Value::Null).into());
        server
    }

    fn disk_change(&mut self, path: &Path, kind: u32) {
        self.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes":[{"uri":uri(path),"type":kind}]}),
        );
    }

    fn initialize_semantics(&mut self) -> Value {
        let initialized = self.request(1, "initialize", json!({"capabilities":{
            "textDocument":{
                "hover":{"contentFormat":["markdown","plaintext"]},
                "semanticTokens":{"requests":{"full":true}, "tokenTypes":[], "tokenModifiers":[], "formats":["relative"]}
            }
        }}));
        self.notify("initialized", json!({}));
        initialized
    }

    fn open(&mut self, path: &Path, text: &str) {
        self.notify(
            "textDocument/didOpen",
            json!({"textDocument":{
                "uri":uri(path),"languageId":"gcsl2","version":1,"text":text
            }}),
        );
    }

    fn stop(&mut self, id: i32) {
        self.request(id, "shutdown", Value::Null);
        self.notify("exit", Value::Null);
        assert!(self.child.wait().unwrap().success());
    }

    fn diagnostics(&self, path: &Path) -> Value {
        let uri = uri(path);
        loop {
            if let Message::Notification(notification) = self.receive()
                && notification.method == "textDocument/publishDiagnostics"
                && notification.params["uri"] == uri
            {
                return notification.params["diagnostics"].clone();
            }
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
