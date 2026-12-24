//! rc58-refs (SPEC A, X15): a `textDocument/references` request that loads and builds modules on
//! demand does not block the session.
//!
//! * a cancelled request is answered with `RequestCancelled` (-32800) within a step, not after the
//!   work, and the request sent again gives the locations of an uninterrupted one;
//! * U1 = (b): a text change sent during the request aborts it at the next safe point with
//!   `ContentModified` (-32801); the work done stays; the request sent again gives the locations;
//! * a hover sent during the request is answered before the request ends, with the content it has
//!   when the server is idle.
//!
//! The server runs as a process (stdio), on a workspace module extending `res.partner` of the
//! Odoo at `COMMUNITY_PATH` (`modules_scope = "dependencies"`): Find References on the model loads
//! hundreds of modules on demand, rebuilds them and visits their files, several seconds, so that a
//! message sent a few hundred milliseconds after the request arrives inside it. A test that finds
//! the request answered before its message was sent says so (too fast a machine). The locations of
//! an uninterrupted request on another server are the expected ones (`baseline`).

use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// A message of the server with its arrival time.
type Place = (String, u32, u32);

const WS_MODELS: &str = "from odoo import fields, models\n\n\nclass P(models.Model):\n    _inherit = 'res.partner'\n\n    def probe(self):\n        return self.env['res.partner']\n\n    note = fields.Char()\n";
/// `res.partner` of `_inherit` (line, column).
const TARGET: (u32, u32) = (4, 20);
/// `Char` of `note`: a hover text that does not depend on what the request loads on demand
/// (the text of a model name lists the classes loaded so far, and that list grows).
const HOVER: (u32, u32) = (9, 19);

type Log = Arc<Mutex<Vec<(Instant, Value)>>>;

struct Session {
    child: Child,
    stdin: Arc<Mutex<ChildStdin>>,
    log: Log,
    next_id: i64,
    root: std::path::PathBuf,
    ws: std::path::PathBuf,
    uri: String,
    text: String,
    _logs: assert_fs::TempDir,
}

fn write_message(stdin: &mut impl Write, message: &Value) {
    let body = message.to_string();
    write!(stdin, "Content-Length: {}\r\n\r\n{}", body.len(), body).unwrap();
    stdin.flush().unwrap();
}

impl Session {
    /// Server started on a new fixture, indexing done, the workspace models opened.
    fn start() -> Self {
        let logs = assert_fs::TempDir::new().unwrap();
        let root = std::fs::canonicalize(logs.path()).unwrap();
        let ws = root.join("ws");
        let module = ws.join("ws_mod");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("__init__.py"), "from . import models\n").unwrap();
        std::fs::write(module.join("__manifest__.py"), "{'name': 'ws_mod', 'depends': ['base']}\n").unwrap();
        std::fs::write(module.join("models.py"), WS_MODELS).unwrap();
        let odoo = std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH: a valid path to an Odoo Community folder");
        std::fs::write(
            ws.join("odools.toml"),
            format!("[[config]]\nname = \"default\"\nodoo_path = \"{odoo}\"\naddons_paths = [\"{}\"]\nmodules_scope = \"dependencies\"\n", ws.display()),
        )
        .unwrap();
        let mut child = Command::new(env!("CARGO_BIN_EXE_odoo_ls_server"))
            .arg("--logs-directory")
            .arg(logs.path())
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            // the module index is cached in the user cache: keep it out of it
            .env("XDG_CACHE_HOME", logs.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("the server binary");
        let stdin = Arc::new(Mutex::new(child.stdin.take().unwrap()));
        let stdout = child.stdout.take().unwrap();
        let log: Log = Arc::default();
        let (log_r, stdin_r) = (log.clone(), stdin.clone());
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
                if let (Some(method), Some(id)) = (message.get("method"), message.get("id")) {
                    let result = match method.as_str() {
                        Some("workspace/configuration") => json!([{"selectedProfile": "default"}]),
                        _ => Value::Null,
                    };
                    write_message(&mut *stdin_r.lock().unwrap(), &json!({"jsonrpc": "2.0", "id": id, "result": result}));
                } else {
                    log_r.lock().unwrap().push((Instant::now(), message));
                }
            }
        });
        let uri = format!("file://{}", module.join("models.py").display());
        let text = WS_MODELS.to_string();
        let mut session = Session { child, stdin, log, next_id: 0, root, ws, uri, text, _logs: logs };
        let ws_uri = format!("file://{}", session.ws.display());
        let id = session.send_request("initialize", json!({
            "processId": null, "rootUri": null,
            "capabilities": {
                "textDocument": {"synchronization": {}, "hover": {"contentFormat": ["markdown"]}},
                "workspace": {"configuration": true, "workspaceFolders": true},
            },
            "workspaceFolders": [{"uri": ws_uri, "name": "ws"}],
        }));
        session.answer(id, Duration::from_secs(60));
        session.notify("initialized", json!({}));
        session.wait_notification(Duration::from_secs(180), |m| m["method"] == "$Odoo/loadingStatusUpdate" && m["params"] == "stop");
        let (uri, text) = (session.uri.clone(), session.text.clone());
        session.notify("textDocument/didOpen", json!({"textDocument": {"uri": uri, "languageId": "python", "version": 1, "text": text}}));
        session
    }

    fn send_request(&mut self, method: &str, params: Value) -> i64 {
        self.next_id += 1;
        let id = self.next_id;
        write_message(&mut *self.stdin.lock().unwrap(), &json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    fn notify(&mut self, method: &str, params: Value) {
        write_message(&mut *self.stdin.lock().unwrap(), &json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// The response to `id`, with its arrival time, if it arrived.
    fn response(&self, id: i64) -> Option<(Instant, Value)> {
        self.log.lock().unwrap().iter().find(|(_, m)| m.get("id") == Some(&json!(id)) && m.get("method").is_none()).cloned()
    }

    fn answer(&mut self, id: i64, timeout: Duration) -> (Instant, Value) {
        let end = Instant::now() + timeout;
        loop {
            if let Some(response) = self.response(id) {
                return response;
            }
            assert!(Instant::now() < end, "no answer to the request {id} within {timeout:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn wait_notification(&mut self, timeout: Duration, matches: impl Fn(&Value) -> bool) {
        let end = Instant::now() + timeout;
        while !self.log.lock().unwrap().iter().any(|(_, m)| matches(m)) {
            assert!(Instant::now() < end, "the notification did not come within {timeout:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn references_params(&self) -> Value {
        let (line, character) = TARGET;
        json!({
            "textDocument": {"uri": self.uri}, "position": {"line": line, "character": character},
            "context": {"includeDeclaration": true},
        })
    }

    fn hover_params(&self) -> Value {
        json!({"textDocument": {"uri": self.uri}, "position": {"line": HOVER.0, "character": HOVER.1}})
    }

    /// Locations of a references response, relative to the fixture root, sorted.
    fn places(&self, response: &Value) -> Vec<Place> {
        assert!(response.get("error").is_none(), "references failed: {response}");
        let root = format!("file://{}/", self.root.display());
        let mut found: Vec<Place> = response["result"]
            .as_array()
            .unwrap_or_else(|| panic!("references answered no list: {response}"))
            .iter()
            .map(|l| {
                (
                    l["uri"].as_str().unwrap().strip_prefix(&root).unwrap_or(l["uri"].as_str().unwrap()).to_string(),
                    l["range"]["start"]["line"].as_u64().unwrap() as u32,
                    l["range"]["start"]["character"].as_u64().unwrap() as u32,
                )
            })
            .collect();
        found.sort();
        found.dedup();
        found
    }

    /// A references request and its answer.
    fn references(&mut self) -> Value {
        let params = self.references_params();
        let id = self.send_request("textDocument/references", params);
        self.answer(id, Duration::from_secs(300)).1
    }

    /// The request that was sent is still running after `delay`: the message to send inside it.
    fn still_running(&self, id: i64, what: &str) {
        assert!(self.response(id).is_none(), "the references request was answered before {what}: the fixture is too small for this machine");
    }

    fn stop(mut self) {
        let id = self.send_request("shutdown", Value::Null);
        self.answer(id, Duration::from_secs(60));
        self.notify("exit", Value::Null);
        let _ = self.child.wait();
    }
}

/// The answer times over their limit. A small excess is what a loaded machine gives: it is kept, so that the checks after
/// it still run, and fails the test at its end with `[time limit]`, which the final check runs again alone. An answer
/// that takes more than twice the limit fails at once.
#[derive(Default)]
struct TimeLimits(Vec<String>);

impl TimeLimits {
    fn check(&mut self, took: Duration, limit: Duration, what: &str) {
        if took < limit {
            return;
        }
        let message = format!("{what}: {took:?}, the limit is {limit:?}");
        assert!(took <= limit * 2, "{message}");
        self.0.push(message);
    }

    fn finish(self) {
        assert!(self.0.is_empty(), "[time limit] {}", self.0.join("; "));
    }
}

/// How long after a message an answer may come
const ANSWER_LIMIT: Duration = Duration::from_millis(1500);

/// The locations of an uninterrupted request on a server of its own (once per run of the tests).
fn baseline() -> &'static Vec<Place> {
    static BASELINE: std::sync::OnceLock<Vec<Place>> = std::sync::OnceLock::new();
    BASELINE.get_or_init(|| {
        let mut session = Session::start();
        let response = session.references();
        let places = session.places(&response);
        session.stop();
        assert!(places.len() > 500, "res.partner is referenced by hundreds of places: {}", places.len());
        places
    })
}

/// One server at a time: each holds the memory of Odoo.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: Mutex<()> = Mutex::new(());
    SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn error_code(response: &Value) -> Option<i64> {
    response["error"]["code"].as_i64()
}

/// The reference of the other tests lasts long enough for a message to arrive inside it (this is
/// not red on base).
#[test]
fn test_refs_yield_uninterrupted_request_lasts_long_enough() {
    let _serial = serial();
    let mut session = Session::start();
    let started = Instant::now();
    let response = session.references();
    let took = started.elapsed();
    assert!(!session.places(&response).is_empty());
    assert!(took > Duration::from_secs(3), "the request lasts {took:?}: too short to send a message inside it");
    session.stop();
}

/// X15: cancelled at once (the cancel is read before the request starts) or inside loading and
/// rebuild, the request is answered with RequestCancelled, and the request sent again gives the
/// locations of the uninterrupted one. On base the answer is `null`, not an error.
#[test]
fn test_refs_yield_cancel_answers_request_cancelled_and_rerun_gives_same_locations() {
    let _serial = serial();
    let mut session = Session::start();
    let expected = baseline().clone();
    let mut limits = TimeLimits::default();
    for delay_ms in [0u64, 300, 1500] {
        let params = session.references_params();
        let id = session.send_request("textDocument/references", params);
        std::thread::sleep(Duration::from_millis(delay_ms));
        session.still_running(id, "the cancel");
        session.notify("$/cancelRequest", json!({"id": id}));
        let cancelled_at = Instant::now();
        let (answered_at, response) = session.answer(id, Duration::from_secs(300));
        assert_eq!(error_code(&response), Some(-32800), "cancel after {delay_ms} ms: RequestCancelled expected, got {response}");
        // within one step of the loading, the rebuild or the visit, not after the whole work
        let late = answered_at.saturating_duration_since(cancelled_at);
        limits.check(late, ANSWER_LIMIT, &format!("cancel after {delay_ms} ms, answered after the cancel"));
    }
    // what the aborted requests did stays usable: the same request gives the same locations
    let again = session.references();
    assert_eq!(session.places(&again), expected, "the request sent again after the cancels");
    let third = session.references();
    assert_eq!(session.places(&third), expected, "and once more, on the state it left");
    session.stop();
    limits.finish();
}

/// U1 = (b), X11: a change of text sent during the request aborts it with ContentModified; the
/// locations of the request sent again are those of the uninterrupted request. On base the
/// request ends with its locations.
#[test]
fn test_refs_yield_text_change_aborts_with_content_modified() {
    let _serial = serial();
    let mut session = Session::start();
    let expected = baseline().clone();
    let params = session.references_params();
    let id = session.send_request("textDocument/references", params);
    std::thread::sleep(Duration::from_millis(300));
    session.still_running(id, "the text change");
    // a comment at the end: the places of the spellings do not move
    session.text.push_str("\n# changed during the request\n");
    let (uri, text) = (session.uri.clone(), session.text.clone());
    session.notify("textDocument/didChange", json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": text}]}));
    let changed_at = Instant::now();
    let (answered_at, response) = session.answer(id, Duration::from_secs(300));
    assert_eq!(error_code(&response), Some(-32801), "ContentModified expected, got {response}");
    let late = answered_at.saturating_duration_since(changed_at);
    let mut limits = TimeLimits::default();
    limits.check(late, ANSWER_LIMIT, "answered after the change");
    // the change is applied (a hover sees the new text, the request sent again runs on it)
    let again = session.references();
    assert_eq!(session.places(&again), expected, "the request sent again after the change");
    session.stop();
    limits.finish();
}

/// A change that arrives while the request has loaded modules, rebuilt and is visiting files
/// aborts it as well (a later safe point than the loading).
#[test]
fn test_refs_yield_text_change_late_in_the_request_aborts_with_content_modified() {
    let _serial = serial();
    let mut session = Session::start();
    let expected = baseline().clone();
    let params = session.references_params();
    let id = session.send_request("textDocument/references", params);
    std::thread::sleep(Duration::from_millis(2500));
    session.still_running(id, "the text change");
    session.text.push_str("\n# changed late\n");
    let (uri, text) = (session.uri.clone(), session.text.clone());
    session.notify("textDocument/didChange", json!({"textDocument": {"uri": uri, "version": 2}, "contentChanges": [{"text": text}]}));
    let (_, response) = session.answer(id, Duration::from_secs(300));
    assert_eq!(error_code(&response), Some(-32801), "ContentModified expected, got {response}");
    let again = session.references();
    assert_eq!(session.places(&again), expected);
    session.stop();
}

/// X7, X9, A6, A12, A13: a hover sent during the request is answered before the request ends, with
/// the content of the idle hover, and the request still gives every location. On base the hover
/// waits for the end of the request.
#[test]
fn test_refs_yield_hover_is_answered_during_the_request() {
    let _serial = serial();
    let mut session = Session::start();
    let expected = baseline().clone();
    // the idle hover: nothing runs
    let params = session.hover_params();
    let id = session.send_request("textDocument/hover", params.clone());
    let idle = session.answer(id, Duration::from_secs(60)).1;
    assert!(idle["result"].to_string().contains("Char"), "the idle hover: {idle}");

    let references_params = session.references_params();
    let references_id = session.send_request("textDocument/references", references_params);
    let mut limits = TimeLimits::default();
    for (i, delay_ms) in [300u64, 700, 1000].into_iter().enumerate() {
        std::thread::sleep(Duration::from_millis(delay_ms));
        session.still_running(references_id, &format!("hover {i}"));
        let sent = Instant::now();
        let hover_id = session.send_request("textDocument/hover", params.clone());
        let (answered_at, hover) = session.answer(hover_id, Duration::from_secs(300));
        assert!(
            session.response(references_id).is_none(),
            "hover {i}: answered only after the references request ended ({:?} after it was sent)",
            answered_at.saturating_duration_since(sent)
        );
        limits.check(answered_at.saturating_duration_since(sent), ANSWER_LIMIT, &format!("hover {i}, answered after it was sent"));
        assert_eq!(hover["result"], idle["result"], "hover {i}: not the idle content");
    }
    let (_, response) = session.answer(references_id, Duration::from_secs(300));
    assert_eq!(session.places(&response), expected, "the request with injected hovers");
    session.stop();
    limits.finish();
}

/// T4b (PLAN, notes after T4): `textDocument/didSave` and `workspace/didChangeWatchedFiles`
/// (PyCharm sends the latter for `.idea/workspace.xml` on every IDE save, the former on autosave)
/// sent during the request do not stop the inline serving: a hover sent after them is answered
/// during the request, within 1.5 s, with the idle content; the references are the baseline; the
/// two notifications are applied after the answer (the server keeps answering, no error). Red
/// until T4b: a buffered mutating notification stops the inline serving, the hover waits.
#[test]
fn test_refs_yield_did_save_and_watched_files_do_not_stop_inline_serving() {
    let _serial = serial();
    let mut session = Session::start();
    let expected = baseline().clone();
    let hover = session.hover_params();
    let id = session.send_request("textDocument/hover", hover.clone());
    let idle = session.answer(id, Duration::from_secs(60)).1;
    assert!(idle["result"].to_string().contains("Char"), "the idle hover: {idle}");

    let references_params = session.references_params();
    let references_id = session.send_request("textDocument/references", references_params);
    std::thread::sleep(Duration::from_millis(300));
    session.still_running(references_id, "didSave");
    let (uri, text) = (session.uri.clone(), session.text.clone());
    session.notify("textDocument/didSave", json!({"textDocument": {"uri": uri}, "text": text}));
    let idea = session.ws.join(".idea");
    std::fs::create_dir_all(&idea).unwrap();
    std::fs::write(idea.join("workspace.xml"), "<project/>\n").unwrap();
    let watched = format!("file://{}", idea.join("workspace.xml").display());
    session.notify("workspace/didChangeWatchedFiles", json!({"changes": [{"uri": watched, "type": 2}]}));
    session.still_running(references_id, "the hover");

    let mut limits = TimeLimits::default();
    for i in 0..2 {
        let sent = Instant::now();
        let hover_id = session.send_request("textDocument/hover", hover.clone());
        let (answered_at, answer) = session.answer(hover_id, Duration::from_secs(300));
        assert!(
            session.response(references_id).is_none(),
            "hover {i} after didSave and didChangeWatchedFiles: answered only after the references request ended ({:?} after it was sent)",
            answered_at.saturating_duration_since(sent)
        );
        limits.check(answered_at.saturating_duration_since(sent), ANSWER_LIMIT, &format!("hover {i}, answered after it was sent"));
        assert_eq!(answer["result"], idle["result"], "hover {i}: not the idle content");
        std::thread::sleep(Duration::from_millis(200));
    }
    let (_, response) = session.answer(references_id, Duration::from_secs(300));
    assert_eq!(session.places(&response), expected, "the request with didSave and watched files during it");
    // the notifications were processed after the answer: the server answers, nothing failed
    let hover_id = session.send_request("textDocument/hover", hover);
    let after = session.answer(hover_id, Duration::from_secs(60)).1;
    assert!(after.get("error").is_none(), "hover after the notifications: {after}");
    assert_eq!(after["result"], idle["result"]);
    let again = session.references();
    assert_eq!(session.places(&again), expected, "references after the buffered notifications");
    session.stop();
    limits.finish();
}

/// Shutdown during Find References: the client sends `shutdown` and `exit` while the request still
/// loads and builds modules; the server process ends within a step, not after the several seconds
/// of the request (`yield_point` aborts on `terminate_rebuild` / the waiting shutdown).
#[test]
fn test_refs_yield_shutdown_stops_a_running_references_request() {
    let _serial = serial();
    let mut session = Session::start();
    let params = session.references_params();
    let id = session.send_request("textDocument/references", params);
    std::thread::sleep(Duration::from_millis(300));
    session.still_running(id, "the shutdown");
    let shutdown_id = session.send_request("shutdown", Value::Null);
    session.notify("exit", Value::Null);
    let sent = Instant::now();
    let end = sent + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = session.child.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < end, "the server did not exit within 30 s of the shutdown and exit during the request");
        std::thread::sleep(Duration::from_millis(10));
    };
    let took = sent.elapsed();
    let _ = (shutdown_id, status);
    println!("the server exited {took:?} after the shutdown");
    // measured: ~0.2 s with the abort at the safe point, ~2.2 s without it (the request runs on)
    let mut limits = TimeLimits::default();
    limits.check(took, Duration::from_millis(1000), "the server exited after the shutdown, the request was not stopped");
    limits.finish();
}
