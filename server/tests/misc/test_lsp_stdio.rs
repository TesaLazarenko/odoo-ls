//! The server as a client sees it: the binary run over stdio, spoken to in JSON-RPC, with the
//! capabilities a client sends as JSON (`workspace.diagnostics` of LSP 3.17, which `lsp_types`
//! reads under another name). Pull diagnostics and their refresh, semantic tokens (full, delta,
//! range) and formatting, end to end.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

struct Client {
    child: Child,
    stdin: ChildStdin,
    notifications: Receiver<Value>,
    responses: Arc<Mutex<HashMap<i64, Value>>>,
    refreshes: Arc<Mutex<usize>>,
    next_id: i64,
    seen: Vec<Value>,
}

fn write_message(stdin: &mut impl Write, message: &Value) {
    let body = message.to_string();
    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    stdin.flush().unwrap();
}

impl Client {
    fn start(logs: &std::path::Path) -> Self {
        Self::start_with(logs, json!({"result": [{"selectedProfile": "default"}]}))
    }

    /// `configuration`: the `result` or `error` the client answers `workspace/configuration` with.
    fn start_with(logs: &std::path::Path, configuration: Value) -> Self {
        Self::start_command(Command::new(env!("CARGO_BIN_EXE_odoo_ls_server")).arg("--logs-directory").arg(logs), configuration)
    }

    fn start_command(command: &mut Command, configuration: Value) -> Self {
        let mut child = command
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server binary");
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, notifications) = channel();
        let responses: Arc<Mutex<HashMap<i64, Value>>> = Arc::default();
        let refreshes: Arc<Mutex<usize>> = Arc::default();
        // answers the requests of the server through its own handle on stdin
        let answers = Arc::new(Mutex::new(None::<ChildStdin>));
        let (responses_r, refreshes_r, answers_r) = (responses.clone(), refreshes.clone(), answers.clone());
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim();
                    if line.is_empty() {
                        break;
                    }
                    if let Some(value) = line.strip_prefix("Content-Length:") {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let message: Value = serde_json::from_slice(&body).unwrap();
                match (message.get("method"), message.get("id")) {
                    (Some(method), Some(id)) => {
                        let mut answer = match method.as_str() {
                            Some("workspace/configuration") => configuration.clone(),
                            Some("workspace/diagnostic/refresh") => {
                                *refreshes_r.lock().unwrap() += 1;
                                json!({"result": null})
                            },
                            _ => json!({"result": null}),
                        };
                        answer["jsonrpc"] = json!("2.0");
                        answer["id"] = match answer.as_object_mut().unwrap().remove("id_in_a_string") {
                            Some(_) => json!(id.to_string()),
                            None => id.clone(),
                        };
                        if let Some(stdin) = answers_r.lock().unwrap().as_mut() {
                            match answer.as_object_mut().unwrap().remove("cut") {
                                Some(_) => {
                                    let body = answer.to_string();
                                    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len() - 1, &body[..body.len() - 1]).unwrap();
                                    stdin.flush().unwrap();
                                },
                                None => write_message(stdin, &answer),
                            }
                        }
                    },
                    (None, Some(id)) => {
                        responses_r.lock().unwrap().insert(id.as_i64().unwrap(), message);
                    },
                    _ => {
                        let _ = sender.send(message);
                    },
                }
            }
        });
        let mut client = Client { child, stdin, notifications, responses, refreshes, next_id: 0, seen: vec![] };
        // one writer: requests and answers go through the same pipe, behind the same lock
        let shared = unsafe_clone_stdin(&mut client);
        *answers.lock().unwrap() = Some(shared);
        client
    }

    fn send(&mut self, message: Value) {
        write_message(&mut self.stdin, &message);
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.request_full(method, params).get("result").cloned().unwrap_or(Value::Null)
    }

    /// The whole response, with its `error` if any.
    fn request_full(&mut self, method: &str, params: Value) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        let start = Instant::now();
        loop {
            if let Some(response) = self.responses.lock().unwrap().remove(&id) {
                return response;
            }
            assert!(start.elapsed() < Duration::from_secs(180), "no answer to {method}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// The notifications until one matches, within `timeout`.
    fn wait_for(&mut self, timeout: Duration, matches: impl Fn(&Value) -> bool) -> Option<Value> {
        let end = Instant::now() + timeout;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match self.notifications.recv_timeout(left) {
                Ok(message) => {
                    self.seen.push(message.clone());
                    if matches(&message) {
                        return Some(message);
                    }
                },
                Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    fn refreshes(&self) -> usize {
        *self.refreshes.lock().unwrap()
    }
}

/// A second handle on the pipe to the server, for the reader thread to answer its requests.
#[cfg(unix)]
fn unsafe_clone_stdin(client: &mut Client) -> ChildStdin {
    use std::os::fd::{AsFd, OwnedFd};
    let fd: OwnedFd = client.stdin.as_fd().try_clone_to_owned().unwrap();
    ChildStdin::from(fd)
}

fn published_for<'a>(seen: &'a [Value], uri: &str) -> Vec<&'a Value> {
    seen.iter()
        .filter(|m| m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri)
        .collect()
}

#[cfg(unix)]
#[test]
fn test_lsp_over_stdio() {
    let temp = assert_fs::TempDir::new().unwrap();
    let workspace = std::fs::canonicalize(temp.path()).unwrap().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("odools.toml"), "[[config]]\nname = \"default\"\n").unwrap();
    let file = workspace.join("script.py");
    let text = "import missing_mod_ols\nimport os\n\n\nclass Greeter:\n    def hello(self, name):\n        x=[1,2]\n        return os.path.join(name, str(x))\n";
    std::fs::write(&file, text).unwrap();
    let uri = format!("file://{}", file.display());
    let logs = temp.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();

    let mut client = Client::start(&logs);
    let capabilities = json!({
        "textDocument": {
            "diagnostic": {"dynamicRegistration": false},
            "semanticTokens": {"requests": {"full": {"delta": true}, "range": true}, "tokenTypes": [], "tokenModifiers": [], "formats": ["relative"]},
            "synchronization": {},
        },
        "workspace": {"configuration": true, "workspaceFolders": true, "diagnostics": {"refreshSupport": true}},
    });
    let init = client.request("initialize", json!({
        "processId": null, "rootUri": null, "capabilities": capabilities,
        "workspaceFolders": [{"uri": format!("file://{}", workspace.display()), "name": "ws"}],
    }));
    let server = &init["capabilities"];
    assert!(server.get("diagnosticProvider").is_some(), "pull diagnostics for a client sending workspace.diagnostics: {server}");
    assert_eq!(server["semanticTokensProvider"]["range"], json!(true));
    assert_eq!(server["semanticTokensProvider"]["full"], json!({"delta": true}));
    assert_eq!(server["documentFormattingProvider"], json!(true));
    client.notify("initialized", json!({}));
    assert!(client.wait_for(Duration::from_secs(120), |m| m["method"] == "$Odoo/loadingStatusUpdate" && m["params"] == "stop").is_some());

    client.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": "python", "version": 1, "text": text}}));
    // the first pull: the diagnostics of the open file, never pushed
    let start = Instant::now();
    let mut report = Value::Null;
    while start.elapsed() < Duration::from_secs(60) {
        report = client.request("textDocument/diagnostic", json!({"textDocument": {"uri": uri}}));
        if report["items"].as_array().is_some_and(|items| !items.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(report["kind"], "full", "{report}");
    let codes = |report: &Value| -> Vec<String> {
        report["items"].as_array().unwrap().iter().filter_map(|d| d["code"].as_str().map(str::to_string)).collect()
    };
    assert_eq!(codes(&report), ["OLS02001"]);
    let unchanged = client.request("textDocument/diagnostic", json!({"textDocument": {"uri": uri}, "previousResultId": report["resultId"]}));
    assert_eq!(unchanged["kind"], "unchanged");
    // an edit: the server asks the client to pull again, and the new diagnostics are pulled
    let refreshes = client.refreshes();
    client.notify("textDocument/didChange", json!({
        "textDocument": {"uri": uri, "version": 2},
        "contentChanges": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}}, "text": "import missing_two_ols\n"}],
    }));
    let start = Instant::now();
    while client.refreshes() == refreshes && start.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(client.refreshes() > refreshes, "workspace/diagnostic/refresh after the edit");
    let start = Instant::now();
    let mut after_edit = Value::Null;
    while start.elapsed() < Duration::from_secs(60) {
        after_edit = client.request("textDocument/diagnostic", json!({"textDocument": {"uri": uri}, "previousResultId": report["resultId"]}));
        if after_edit["kind"] == "full" && codes(&after_edit).len() == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(codes(&after_edit), ["OLS02001", "OLS02001"], "{after_edit}");
    client.wait_for(Duration::from_millis(500), |_| false);
    assert!(published_for(&client.seen, &uri).iter().all(|m| m["params"]["diagnostics"].as_array().unwrap().is_empty()),
        "nothing pushed for the open file");

    // semantic tokens: full, delta without change, delta after an edit, range
    let full = client.request("textDocument/semanticTokens/full", json!({"textDocument": {"uri": uri}}));
    let data: Vec<u64> = full["data"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert!(!data.is_empty() && full["resultId"].is_string(), "{full}");
    let delta = client.request("textDocument/semanticTokens/full/delta", json!({"textDocument": {"uri": uri}, "previousResultId": full["resultId"]}));
    assert_eq!(delta["edits"], json!([]), "{delta}");
    client.notify("textDocument/didChange", json!({
        "textDocument": {"uri": uri, "version": 3},
        "contentChanges": [{"range": {"start": {"line": 9, "character": 0}, "end": {"line": 9, "character": 0}}, "text": "\n    def bye(self, other):\n        return os.path.basename(self.hello(other))\n"}],
    }));
    std::thread::sleep(Duration::from_millis(1500));
    let delta = client.request("textDocument/semanticTokens/full/delta", json!({"textDocument": {"uri": uri}, "previousResultId": delta["resultId"]}));
    let new_full = client.request("textDocument/semanticTokens/full", json!({"textDocument": {"uri": uri}}));
    let mut applied = data.clone();
    let mut edits: Vec<Value> = delta["edits"].as_array().cloned().unwrap_or_default();
    edits.sort_by_key(|e| std::cmp::Reverse(e["start"].as_u64().unwrap()));
    for edit in edits.iter() {
        let start = edit["start"].as_u64().unwrap() as usize;
        let deleted = edit["deleteCount"].as_u64().unwrap() as usize;
        let inserted: Vec<u64> = edit["data"].as_array().cloned().unwrap_or_default().iter().map(|v| v.as_u64().unwrap()).collect();
        applied.splice(start..start + deleted, inserted);
    }
    let new_data: Vec<u64> = new_full["data"].as_array().unwrap().iter().map(|v| v.as_u64().unwrap()).collect();
    assert!(!edits.is_empty() && applied == new_data, "the delta gives the new tokens: {delta} / {new_full}");
    let first_line = new_data[0];
    let range = client.request("textDocument/semanticTokens/range", json!({
        "textDocument": {"uri": uri},
        "range": {"start": {"line": first_line, "character": 0}, "end": {"line": first_line + 1, "character": 0}},
    }));
    let range_data = range["data"].as_array().unwrap();
    assert!(!range_data.is_empty() && range_data.len() < new_data.len() && range_data[0] == json!(first_line), "{range}");

    // formatting, with ruff when installed
    if Command::new("ruff").arg("--version").output().is_ok() {
        let edits = client.request("textDocument/formatting", json!({"textDocument": {"uri": uri}, "options": {"tabSize": 4, "insertSpaces": true}}));
        assert!(edits.as_array().is_some_and(|e| e.iter().any(|e| e["newText"].as_str().unwrap().contains("x = [1, 2]"))), "{edits}");
    }

    // an undeclared request is answered with MethodNotFound, and the server keeps working
    let pos = json!({"textDocument": {"uri": uri}, "position": {"line": 5, "character": 8}}); // class Greeter, after the import added above
    let undeclared = client.request_full("textDocument/typeDefinition", pos.clone());
    assert_eq!(undeclared["error"]["code"], json!(-32601), "{undeclared}");
    let hover = client.request("textDocument/hover", pos);
    assert!(hover.to_string().contains("Greeter"), "{hover}");

    // parameters that cannot be read: InvalidParams for a request, a notification is ignored, the server keeps working
    let invalid = [json!({"textDocument": 1}), json!([1]), Value::Null];
    for method in ["hover", "definition", "declaration", "references", "documentSymbol", "completion", "semanticTokens/full", "rename", "signatureHelp"] {
        for params in invalid.iter() {
            let answer = client.request_full(&format!("textDocument/{method}"), params.clone());
            assert_eq!(answer["error"]["code"], json!(-32602), "{method} {params}: {answer}");
        }
    }
    // as a completion of a client that leaves out `triggerKind`
    let no_kind = client.request_full("textDocument/completion", json!({"textDocument": {"uri": uri}, "position": {"line": 5, "character": 8}, "context": {}}));
    assert_eq!(no_kind["error"]["code"], json!(-32602), "{no_kind}");
    for method in ["workspace/symbol", "workspaceSymbol/resolve", "completionItem/resolve"] {
        let answer = client.request_full(method, json!([1, {"x": 2}]));
        assert_eq!(answer["error"]["code"], json!(-32602), "{method}: {answer}");
    }
    for method in ["textDocument/didOpen", "textDocument/didChange", "textDocument/didSave", "textDocument/didClose", "workspace/didChangeConfiguration",
        "workspace/didChangeWorkspaceFolders", "workspace/didChangeWatchedFiles", "workspace/didCreateFiles", "workspace/didRenameFiles",
        "workspace/didDeleteFiles", "$/cancelRequest"] {
        client.notify(method, json!([1]));
    }
    // a change of a file whose didOpen could not be read, a reversed range, an unknown event, the URI of no file
    let new_uri = format!("file://{}", workspace.join("new.py").display());
    client.notify("textDocument/didOpen", json!({"textDocument": {"uri": new_uri, "languageId": "python", "text": "a = 1\n"}}));
    let range = |from: u32, to: u32| json!({"start": {"line": from, "character": 0}, "end": {"line": to, "character": 0}});
    client.notify("textDocument/didChange", json!({"textDocument": {"uri": new_uri, "version": 2}, "contentChanges": [{"range": range(0, 0), "text": "b"}]}));
    client.notify("textDocument/didChange", json!({"textDocument": {"uri": new_uri, "version": 3}, "contentChanges": []}));
    client.notify("textDocument/didChange", json!({"textDocument": {"uri": uri, "version": 90}, "contentChanges": [{"range": range(1, 0), "text": "\n"}]}));
    client.notify("workspace/didChangeWatchedFiles", json!({"changes": [{"uri": new_uri, "type": 7}]}));
    for other in ["gitlens://abc/m.py", "vscode-vfs://github/x/m.py", "file://host/x.py", ""] {
        for method in ["codeLens", "references", "documentHighlight", "foldingRange"] {
            client.request(&format!("textDocument/{method}"), json!({"textDocument": {"uri": other}, "position": {"line": 0, "character": 0}, "context": {"includeDeclaration": true}}));
        }
    }
    let hover = client.request("textDocument/hover", json!({"textDocument": {"uri": uri}, "position": {"line": 5, "character": 8}}));
    assert!(hover.to_string().contains("Greeter"), "{hover}");

    // closed: pushed again (a file of the workspace)
    client.notify("textDocument/didClose", json!({"textDocument": {"uri": uri}}));
    let pushed = client.wait_for(Duration::from_secs(30), |m| {
        m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri && m["params"]["diagnostics"].as_array().is_some_and(|d| !d.is_empty())
    });
    let pushed = pushed.expect("the diagnostics of the closed file are pushed again");
    // the edits were not saved: those of the file on the disk
    assert_eq!(codes(&json!({"items": pushed["params"]["diagnostics"]})), ["OLS02001"], "{pushed}");

    client.request("shutdown", Value::Null);
    client.notify("exit", Value::Null);
    let status = client.child.wait().unwrap();
    assert!(status.success());
}

/// Clients that are not as the protocol wants: the server answers what it can and goes on.
#[cfg(unix)]
#[test]
fn test_lsp_of_odd_clients() {
    let temp = assert_fs::TempDir::new().unwrap();
    let workspace = std::fs::canonicalize(temp.path()).unwrap().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("odools.toml"), "[[config]]\nname = \"default\"\n").unwrap();
    let file = workspace.join("script.py");
    let text = "class Greeter:\n    def hello(self):\n        return self.hello()\n";
    std::fs::write(&file, text).unwrap();
    let uri = format!("file://{}", file.display());
    let logs = temp.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let folder = format!("file://{}", workspace.display());
    let initialize = json!({
        "processId": null, "rootUri": null, "capabilities": {"workspace": {"configuration": true, "workspaceFolders": true}},
        "workspaceFolders": [{"uri": folder, "name": "ws"}],
    });
    let loaded = |client: &mut Client| client.wait_for(Duration::from_secs(120), |m| m["method"] == "$Odoo/loadingStatusUpdate" && m["params"] == "stop").is_some();
    let hovers = |client: &mut Client| {
        client.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": "python", "version": 1, "text": text}}));
        let hover = client.request("textDocument/hover", json!({"textDocument": {"uri": uri}, "position": {"line": 0, "character": 8}}));
        hover.to_string().contains("Greeter")
    };

    // before the initialization: a request is refused, the rest ignored; `initialize` may be sent again after an error
    let mut client = Client::start(&logs);
    let early = client.request_full("textDocument/hover", json!({"textDocument": {"uri": uri}, "position": {"line": 0, "character": 8}}));
    assert_eq!(early["error"]["code"], json!(-32002), "{early}");
    client.notify("textDocument/didOpen", json!({}));
    let mut odd = initialize.clone();
    odd["workspaceFolders"] = json!(5);
    let refused = client.request_full("initialize", odd.clone());
    assert_eq!(refused["error"]["code"], json!(-32602), "{refused}");
    odd["workspaceFolders"] = initialize["workspaceFolders"].clone();
    odd["trace"] = json!("weird");
    odd["processId"] = json!(-1);
    odd["capabilities"]["textDocument"] = json!("all");
    let answer = client.request_full("initialize", odd);
    assert!(answer["result"]["capabilities"].is_object(), "{answer}");
    client.send(json!({"jsonrpc": "2.0", "id": 77, "result": null}));
    client.notify("initialized", json!({}));
    // responses to no request, messages that are none
    for message in [json!({"jsonrpc": "2.0", "id": 0, "result": "early"}), json!({"jsonrpc": "2.0", "id": 77, "result": ["x"]}),
        json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "x"}}), json!([]), json!(1),
        json!({"jsonrpc": "2.0", "id": 1.5, "method": "textDocument/hover", "params": {}})] {
        client.send(message);
    }
    client.stdin.write_all(b"Content-Length: 9\r\n\r\n{not json").unwrap();
    // half of a character
    client.stdin.write_all(b"Content-Length: 72\r\n\r\n{\"jsonrpc\": \"2.0\", \"method\": \"odd/surrogate\", \"params\": {\"a\": \"\\ud83d\"}}").unwrap();
    // a notification with an id of nothing
    client.send(json!({"jsonrpc": "2.0", "id": null, "method": "workspace/didChangeWatchedFiles", "params": {"changes": []}}));
    client.stdin.flush().unwrap();
    assert!(loaded(&mut client));
    assert!(hovers(&mut client));
    // a path that is not UTF-8
    let odd_uri = format!("{folder}/%FF%FE.py");
    client.notify("textDocument/didOpen", json!({"textDocument": {"uri": odd_uri, "languageId": "python", "version": 1, "text": "x = 1\n"}}));
    client.notify("workspace/didChangeWatchedFiles", json!({"changes": [{"uri": odd_uri, "type": 1}, {"uri": odd_uri, "type": 2}, {"uri": odd_uri, "type": 3}]}));
    client.request("textDocument/documentSymbol", json!({"textDocument": {"uri": odd_uri}}));
    assert!(hovers(&mut client));
    client.request("shutdown", Value::Null);
    client.notify("exit", Value::Null);
    assert!(client.child.wait().unwrap().success());

    // a client that has no configuration to give
    for configuration in [json!({"result": null}), json!({"result": []}), json!({"result": "x"}), json!({"error": {"code": -1, "message": "x"}}),
        // not as the protocol wants
        json!({"error": {}}), json!({"error": {"code": 1.5, "message": null}}), json!({"result": [{"selectedProfile": "default"}], "id_in_a_string": true}),
        // that cannot be read at all
        json!({"result": [{"selectedProfile": "default"}], "cut": true})] {
        let mut client = Client::start_with(&logs, configuration.clone());
        client.request("initialize", initialize.clone());
        client.notify("initialized", json!({}));
        assert!(loaded(&mut client), "{configuration}");
        assert!(hovers(&mut client), "{configuration}");
        client.request("shutdown", Value::Null);
        client.notify("exit", Value::Null);
        assert!(client.child.wait().unwrap().success());
    }
}

/// A stream whose framing is broken (here a size shorter than the message, so that the rest is no header) cannot be
/// read on: the reader ends, and so does the server, with success. It does not stay alive waiting for a client that
/// cannot be understood.
#[cfg(unix)]
#[test]
fn test_broken_framing_ends_the_server() {
    let temp = assert_fs::TempDir::new().unwrap();
    let workspace = std::fs::canonicalize(temp.path()).unwrap().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("odools.toml"), "[[config]]\nname = \"default\"\n").unwrap();
    let logs = temp.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let folder = format!("file://{}", workspace.display());
    let mut client = Client::start(&logs);
    client.request("initialize", json!({
        "processId": null, "rootUri": null, "capabilities": {"workspace": {"configuration": true, "workspaceFolders": true}},
        "workspaceFolders": [{"uri": folder, "name": "ws"}],
    }));
    client.notify("initialized", json!({}));
    assert!(client.wait_for(Duration::from_secs(120), |m| m["method"] == "$Odoo/loadingStatusUpdate" && m["params"] == "stop").is_some());
    // 20 bytes of a message of 55: what is left, up to the line end, is no header. The input stays open.
    client.stdin.write_all(b"Content-Length: 20\r\n\r\n{\"jsonrpc\": \"2.0\", \"method\": \"odd/short\", \"params\": {}}\r\n").unwrap();
    client.stdin.flush().unwrap();
    let end = Instant::now() + Duration::from_secs(60);
    let status = loop {
        if let Some(status) = client.child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= end {
            let _ = client.child.kill();
            let _ = client.child.wait();
            panic!("the server is alive 60 s after a frame whose size is shorter than its message");
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    assert!(status.success(), "{status:?}");
}

/// The ESLint config of the home directory is that of the projects that have none.
#[cfg(unix)]
#[test]
fn test_personal_lint_config() {
    let temp = assert_fs::TempDir::new().unwrap();
    let home = std::fs::canonicalize(temp.path()).unwrap();
    let workspace = home.join("ws");
    std::fs::create_dir_all(workspace.join("own")).unwrap();
    std::fs::write(workspace.join("odools.toml"), "[[config]]\nname = \"default\"\n").unwrap();
    std::fs::write(home.join(".eslintrc.json"), r#"{"rules": {"no-console": "error"}, "ignorePatterns": ["gen.js"]}"#).unwrap();
    std::fs::write(workspace.join("own").join(".eslintrc.json"), r#"{"rules": {"no-debugger": "error"}}"#).unwrap();
    let logs = home.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let folder = format!("file://{}", workspace.display());
    let mut client = Client::start_command(Command::new(env!("CARGO_BIN_EXE_odoo_ls_server")).arg("--logs-directory").arg(&logs).env("HOME", &home),
        json!({"result": [{"selectedProfile": "default"}]}));
    client.request("initialize", json!({
        "processId": null, "rootUri": null, "capabilities": {"workspace": {"configuration": true, "workspaceFolders": true}},
        "workspaceFolders": [{"uri": folder, "name": "ws"}],
    }));
    client.notify("initialized", json!({}));
    assert!(client.wait_for(Duration::from_secs(120), |m| m["method"] == "$Odoo/loadingStatusUpdate" && m["params"] == "stop").is_some());
    let text = "console.log(1);\ndebugger;\n";
    for (name, codes) in [("gen.js", vec![]), ("a.js", vec!["oxc_eslint(no-console)"]), ("own/a.js", vec!["oxc_eslint(no-debugger)"])] {
        let uri = format!("{folder}/{name}");
        std::fs::write(workspace.join(name), text).unwrap();
        client.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": "javascript", "version": 1, "text": text}}));
        client.request("textDocument/documentSymbol", json!({"textDocument": {"uri": uri}}));
        let published = client.wait_for(Duration::from_secs(if codes.is_empty() { 1 } else { 30 }), |m| m["method"] == "textDocument/publishDiagnostics"
            && m["params"]["uri"] == json!(uri) && !m["params"]["diagnostics"].as_array().unwrap().is_empty());
        let found: Vec<_> = published.iter().flat_map(|m| m["params"]["diagnostics"].as_array().unwrap()).map(|d| d["code"].as_str().unwrap().to_string()).collect();
        assert_eq!(found, codes, "{name}");
    }
    client.request("shutdown", Value::Null);
    client.notify("exit", Value::Null);
    assert!(client.child.wait().unwrap().success());
}

/// An `odoo_path` of the config file that is no Odoo is rejected by the configuration: the user
/// is told so by `window/showMessage`, that every client shows. And a progress ends once.
#[cfg(unix)]
#[test]
fn test_rejected_odoo_path_is_shown_and_progress_ends_once() {
    let temp = assert_fs::TempDir::new().unwrap();
    let workspace = std::fs::canonicalize(temp.path()).unwrap().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("odools.toml"), "[[config]]\nname = \"default\"\nodoo_path = \"/nonexistent-odoo-ols\"\n").unwrap();
    let logs = temp.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let mut client = Client::start(&logs);
    client.request("initialize", json!({
        "processId": null, "rootUri": null,
        "capabilities": {"workspace": {"configuration": true, "workspaceFolders": true}, "window": {"workDoneProgress": true}},
        "workspaceFolders": [{"uri": format!("file://{}", workspace.display()), "name": "ws"}],
    }));
    client.notify("initialized", json!({}));
    assert!(client.wait_for(Duration::from_secs(120), |m| m["method"] == "$Odoo/loadingStatusUpdate" && m["params"] == "stop").is_some());
    // what follows the end of the loading
    client.wait_for(Duration::from_secs(2), |_| false);
    let shown: Vec<&str> = client.seen.iter().filter(|m| m["method"] == "window/showMessage").filter_map(|m| m["params"]["message"].as_str()).collect();
    assert!(shown.iter().any(|message| message.contains("odoo_path") && message.contains("/nonexistent-odoo-ols")), "{shown:?}");
    let mut ends: HashMap<String, usize> = HashMap::new();
    let mut begins = 0;
    for progress in client.seen.iter().filter(|m| m["method"] == "$/progress") {
        match progress["params"]["value"]["kind"].as_str() {
            Some("begin") => begins += 1,
            Some("end") => *ends.entry(progress["params"]["token"].to_string()).or_default() += 1,
            _ => {},
        }
    }
    assert_eq!(begins, 1, "the loading is one progress, whatever the number of rebuilds");
    assert_eq!(ends.len(), begins, "every progress ends: {ends:?}");
    assert!(ends.values().all(|&count| count == 1), "a progress ends once: {ends:?}");
    client.request("shutdown", Value::Null);
    client.notify("exit", Value::Null);
    assert!(client.child.wait().unwrap().success());
}

/// The client leaves a request of the server unanswered and closes the connection while the server waits for
/// it: the process must exit, not stay alive on a later request nobody will answer (item 2 of rc57-fixes).
/// The request is the first one after `initialized`, `client/registerCapability`. NOTE: on 8496b409 this is
/// green, not red: the process stays alive only when ONE item of the main thread sends two requests after the
/// break (the first one eats the `Shutdown`, the second blocks forever), and no small workspace does that with
/// the current one-progress-per-scope code (see the hand-back of T2.0). The child is killed at the deadline,
/// so that a failing run does not hang the suite.
#[cfg(unix)]
#[test]
fn test_server_exits_when_the_stream_breaks_while_it_waits() {
    let temp = assert_fs::TempDir::new().unwrap();
    let workspace = std::fs::canonicalize(temp.path()).unwrap().join("ws");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(workspace.join("odools.toml"), "[[config]]\nname = \"default\"\n").unwrap();
    std::fs::write(workspace.join("script.py"), "import os\n").unwrap();
    let logs = temp.path().join("logs");
    std::fs::create_dir_all(&logs).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_odoo_ls_server"))
        .arg("--logs-directory").arg(&logs)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null())
        .spawn()
        .expect("the server binary");
    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sender, messages) = channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    return;
                }
                let line = line.trim();
                if line.is_empty() {
                    break;
                }
                if let Some(value) = line.strip_prefix("Content-Length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            if reader.read_exact(&mut body).is_err() {
                return;
            }
            // the output stays drained after the test stops looking at it
            let _ = sender.send(serde_json::from_slice::<Value>(&body).unwrap());
        }
    });
    let kill_and_fail = |child: &mut Child, why: String| -> ! {
        let _ = child.kill();
        let _ = child.wait();
        panic!("{why}");
    };
    write_message(&mut stdin, &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "processId": null, "rootUri": null,
        "capabilities": {
            "workspace": {"configuration": true, "workspaceFolders": true, "didChangeWatchedFiles": {"dynamicRegistration": true}},
            "window": {"workDoneProgress": true},
        },
        "workspaceFolders": [{"uri": format!("file://{}", workspace.display()), "name": "ws"}],
    }}));
    let started = Instant::now();
    // answer everything but the first registration, on which the stream breaks
    loop {
        if started.elapsed() > Duration::from_secs(180) {
            kill_and_fail(&mut child, "the server did not ask to register capabilities".to_string());
        }
        let message = match messages.recv_timeout(Duration::from_millis(200)) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => kill_and_fail(&mut child, "the server closed its output before the registration".to_string()),
        };
        match (message.get("method").and_then(Value::as_str), message.get("id")) {
            (None, Some(id)) if id == 1 => {
                write_message(&mut stdin, &json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}));
            },
            (Some("client/registerCapability"), Some(_)) => break,
            (Some(method), Some(id)) => {
                let result = if method == "workspace/configuration" { json!([{"selectedProfile": "default"}]) } else { Value::Null };
                write_message(&mut stdin, &json!({"jsonrpc": "2.0", "id": id, "result": result}));
            },
            _ => {},
        }
    }
    drop(stdin);

    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match child.try_wait().unwrap() {
            Some(_) => break,
            None if Instant::now() >= deadline => kill_and_fail(
                &mut child,
                "the server is still alive 60 s after the client closed stdin while it waited for an answer".to_string(),
            ),
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}
