//! Tests of the bridge to TypeScript 7, which the server drives through LSP (`tsc --lsp --stdio`):
//! the configuration (`typescript_command`, the old `tsserver_command`, a TypeScript that does not
//! speak LSP), the project file written in the cache directory, the diagnostics of opened files, the
//! document symbols and semantic tokens, and a root added after start.
//!
//! Gated on the env var `TYPESCRIPT_COMMAND` (the path of the `tsc` of TypeScript 7) like
//! `test_js_owl_features`: a test skips without it. `test_typescript_that_does_not_speak_lsp` also
//! wants TypeScript 6, installed next to TypeScript 7 (`.../ts/6.0.3`, or `TYPESCRIPT6_BIN` = its `.bin`).
//! The tests that need Odoo's sources want `COMMUNITY_PATH`, as the whole suite.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use assert_fs::TempDir;
use assert_fs::prelude::*;
use crossbeam_channel::Receiver;
use lsp_server::Message;
use lsp_types::{
    DiagnosticSeverity, DidChangeTextDocumentParams, DidOpenTextDocumentParams, DocumentSymbol, DocumentSymbolResponse,
    GotoDefinitionParams, GotoDefinitionResponse, Position, SemanticTokensParams, SemanticTokensResult, SymbolKind,
    CompletionParams, CompletionResponse, Documentation, FileChangeType, FileDelete, FileEvent, MarkupKind,
    DeleteFilesParams, DidChangeWatchedFilesParams, HoverContents, HoverParams, Range,
    TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams, Uri,
    VersionedTextDocumentIdentifier,
};
use odoo_ls_server::S;
use odoo_ls_server::constants::DiagnosticSource;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::tsserver_bridge::TsServerBridge;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::core::tsserver_paths::generate_paths_map;
use odoo_ls_server::features::document_symbols::DocumentSymbolFeature;
use odoo_ls_server::features::semantic_tokens::SemanticTokensFeature;
use odoo_ls_server::threads::{SessionInfo, ThreadMessage};
use odoo_ls_server::utils::{PathSanitizer, odoo_ls_cache_dir};
use ruff_source_file::PositionEncoding;

use crate::common;
use crate::common::run_no_fail_fast;

/// At most one TypeScript process of these tests at a time: the machine has a memory cap.
static ONE_TYPESCRIPT: Mutex<()> = Mutex::new(());

pub(crate) fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_TYPESCRIPT.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn typescript_or_skip(test: &str) -> Option<String> {
    let command = common::typescript_command();
    if command.is_none() {
        eprintln!("skipping {test}: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it");
    }
    command
}

// — helpers —

fn drain(session: &SessionInfo) -> Vec<Message> {
    std::iter::from_fn(|| session._consume_message()).collect()
}

/// `(level, text)` of every config diagnostic message sent to the client; level 0 info, 1 warning, 2 error.
fn config_diagnostics(messages: &[Message]) -> Vec<(u64, String)> {
    let mut found = vec![];
    for message in messages {
        if let Message::Notification(notification) = message
            && notification.method == "$Odoo/diagnostic_config"
        {
            for item in notification.params["messages"].as_array().into_iter().flatten() {
                found.push((item["level"].as_u64().expect("level"), item["message"].as_str().expect("message").to_string()));
            }
        }
    }
    found
}

/// A file of the tests: its content is what the client holds, its carets are found like `FixtureFile`'s.
struct TsFile {
    path: String,
    uri: Uri,
    content: String,
}

impl TsFile {
    fn write(dir: &Path, relative: &str, content: &str) -> TsFile {
        let path = dir.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        TsFile::at(&path.sanitize(), content)
    }

    fn at(path: &str, content: &str) -> TsFile {
        TsFile { path: path.to_string(), uri: FileMgr::pathname2uri(path), content: content.to_string() }
    }

    fn open(&self, session: &mut SessionInfo) {
        self.open_with(session, &self.content);
    }

    fn open_with(&self, session: &mut SessionInfo, text: &str) {
        Odoo::handle_did_open(session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri: self.uri.clone(),
                language_id: if self.path.ends_with(".xml") { "xml" } else { "javascript" }.to_string(),
                version: 1,
                text: text.to_string(),
            },
        });
    }

    /// A full-document change, as clients that do not send ranges do.
    fn replace(&mut self, session: &mut SessionInfo, version: i32, text: &str) {
        self.content = text.to_string();
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: self.uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.to_string() }],
        });
    }

    /// A ranged (incremental) edit: what editors that negotiated incremental sync send.
    fn insert_at(&self, session: &mut SessionInfo, version: i32, line: u32, character: u32, text: &str) {
        let at = Position::new(line, character);
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: self.uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: Some(Range { start: at, end: at }), range_length: None, text: text.to_string() }],
        });
    }

    fn completions(&self, session: &mut SessionInfo, snippet: &str) -> Vec<lsp_types::CompletionItem> {
        let params = CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: self.uri.clone() },
                position: self.caret(snippet),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            context: None,
        };
        match Odoo::handle_autocomplete(session, params).expect("completion request failed") {
            Some(CompletionResponse::Array(items)) => items,
            Some(CompletionResponse::List(list)) => list.items,
            None => vec![],
        }
    }

    fn semantic_tokens(&self, session: &mut SessionInfo) -> Vec<(u32, u32, u32, u32, u32)> {
        let Some(SemanticTokensResult::Tokens(tokens)) = Odoo::handle_semantic_tokens(session, SemanticTokensParams {
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            text_document: TextDocumentIdentifier { uri: self.uri.clone() },
        }).expect("semantic tokens request failed") else {
            panic!("no semantic tokens for {}", self.path);
        };
        // absolute (line, start, length, type, modifiers)
        let (mut line, mut start) = (0u32, 0u32);
        let mut found = vec![];
        for token in &tokens.data {
            line += token.delta_line;
            start = if token.delta_line == 0 { start + token.delta_start } else { token.delta_start };
            found.push((line, start, token.length, token.token_type, token.token_modifiers_bitset));
        }
        found
    }

    /// Like [`Self::semantic_tokens`], but an answer without tokens is an empty list.
    fn semantic_tokens_or_empty(&self, session: &mut SessionInfo) -> Vec<(u32, u32, u32, u32, u32)> {
        match Odoo::handle_semantic_tokens(session, SemanticTokensParams {
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
            text_document: TextDocumentIdentifier { uri: self.uri.clone() },
        }) {
            Ok(Some(SemanticTokensResult::Tokens(tokens))) => {
                let (mut line, mut start) = (0u32, 0u32);
                tokens.data.iter().map(|t| {
                    line += t.delta_line;
                    start = if t.delta_line == 0 { start + t.delta_start } else { t.delta_start };
                    (line, start, t.length, t.token_type, t.token_modifiers_bitset)
                }).collect()
            }
            _ => vec![],
        }
    }

    /// Position (UTF-16) of the `|` of `snippet`, which occurs once in the file.
    fn caret(&self, snippet: &str) -> Position {
        let caret = snippet.find('|').expect("snippet should carry a `|` caret");
        let text = snippet.replace('|', "");
        let mut found = self.content.match_indices(&text);
        let (start, _) = found.next().unwrap_or_else(|| panic!("{snippet:?} not found in {}", self.path));
        assert!(found.next().is_none(), "{snippet:?} occurs more than once in {}", self.path);
        let offset = start + caret;
        let line_start = self.content[..offset].rfind('\n').map_or(0, |nl| nl + 1);
        Position::new(
            self.content[..offset].matches('\n').count() as u32,
            self.content[line_start..offset].encode_utf16().count() as u32,
        )
    }

    /// `(path, start line, start character)` of every definition at the caret.
    fn definitions(&self, session: &mut SessionInfo, snippet: &str) -> Vec<(String, u32, u32)> {
        let params = GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri: self.uri.clone() },
                position: self.caret(snippet),
            },
            work_done_progress_params: Default::default(),
            partial_result_params: Default::default(),
        };
        let Some(response) = Odoo::handle_goto_definition(session, params).expect("definition request failed") else {
            return vec![];
        };
        let targets: Vec<(Uri, lsp_types::Range)> = match response {
            GotoDefinitionResponse::Scalar(location) => vec![(location.uri, location.range)],
            GotoDefinitionResponse::Array(locations) => locations.into_iter().map(|l| (l.uri, l.range)).collect(),
            GotoDefinitionResponse::Link(links) => links.into_iter().map(|l| (l.target_uri, l.target_range)).collect(),
        };
        targets
            .into_iter()
            .map(|(uri, range)| (FileMgr::uri2pathname(uri.as_str()), range.start.line, range.start.character))
            .collect()
    }
}

/// One diagnostic as TypeScript pushed it to the main thread.
struct SeenItem {
    start: (u32, u32),
    end: (u32, u32),
    severity: DiagnosticSeverity,
    code: String,
    message: String,
}

struct Seen {
    file: String,
    level: DiagnosticSource,
    items: Vec<SeenItem>,
}

impl Seen {
    fn item(&self, code: u32) -> Option<&SeenItem> {
        self.items.iter().find(|item| item.code.ends_with(&code.to_string()))
    }
}

/// What the main thread does with the diagnostics TypeScript pushes: take them off the channel, record
/// them and hand them to the server (which publishes them), until `done` says enough or the time is up.
fn pump(session: &mut SessionInfo, events: &Receiver<ThreadMessage>, timeout: Duration, mut done: impl FnMut(&[Seen]) -> bool) -> Vec<Seen> {
    let deadline = Instant::now() + timeout;
    let mut seen = vec![];
    while Instant::now() < deadline && !done(&seen) {
        match events.recv_timeout(Duration::from_millis(100)) {
            Ok(ThreadMessage::TsServerDiagnostics(message)) => {
                seen.push(Seen {
                    file: message.file.clone(),
                    level: message.diagnostic_level,
                    items: message.diagnostics.iter().map(|d| SeenItem {
                        start: (d.range.start.line, d.range.start.character),
                        end: (d.range.end.line, d.range.end.character),
                        severity: d.severity,
                        code: d.code.clone(),
                        message: d.message.clone(),
                    }).collect(),
                });
                Odoo::handle_tsserver_new_diagnostics(session, message);
            }
            Ok(_) | Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
    seen
}

fn has(seen: &[Seen], file: &str, level: DiagnosticSource, code: u32) -> bool {
    seen.iter().any(|s| s.file == file && s.level == level && s.item(code).is_some())
}

/// A session with a bridge to TypeScript 7 and no Odoo, `ts_check` on, UTF-16 positions.
macro_rules! start_standalone {
    ($command:expr, $odoo:ident, $session:ident, $events:ident) => {
        let (mut $odoo, mut config) = common::setup_server_with_typescript(false, &$command);
        config.set_bool(ConfigKey::TsCheck, true);
        #[allow(unused_variables)]
        let ($session, $events) = common::create_init_session_with_typescript(&mut $odoo, config);
        #[allow(unused_mut)]
        let mut $session = $session;
        $session.sync_odoo.encoding = PositionEncoding::Utf16;
        assert!(
            $session.sync_odoo.tsserver_bridge.is_some(),
            "TypeScript did not start with TYPESCRIPT_COMMAND={:?}",
            $command
        );
    };
}

// — configuration —

#[test]
/// `typescript_command` starts TypeScript 7 as `tsc --lsp --stdio`; the bridge reports a TypeScript 7 version
/// and the client hears nothing about TypeScript.
fn test_typescript_command_starts_the_bridge() {
    let Some(command) = typescript_or_skip("test_typescript_command_starts_the_bridge") else { return };
    let _guard = one_at_a_time();
    let (mut odoo, config) = common::setup_server_with_typescript(false, &command);
    let (session, _events) = common::create_init_session_with_typescript(&mut odoo, config);
    let bridge = session.sync_odoo.tsserver_bridge.as_ref().expect("the bridge must start with typescript_command");
    assert!(bridge.major_version().is_some_and(|major| major >= 7), "version {:?}", bridge.version());
    let mut diagnostics = config_diagnostics(&drain(&session));
    // TypeScript 7.0 works but lacks import-statement completion: its one allowed diagnostic is the 7.1 warning
    // (checked by test_typescript_7_0_starts_with_a_version_warning)
    if bridge.version().is_some_and(|version| version.starts_with("7.0.")) {
        diagnostics.retain(|(_, text)| !text.contains("7.1"));
    }
    assert!(diagnostics.is_empty(), "a working TypeScript raises no other config diagnostic, got {diagnostics:?}");
}

#[test]
/// The old key `tsserver_command` still holds the command, and says to rename it.
fn test_tsserver_command_is_accepted_with_a_warning() {
    let Some(command) = typescript_or_skip("test_tsserver_command_is_accepted_with_a_warning") else { return };
    let _guard = one_at_a_time();
    let (mut odoo, mut config) = common::setup_server(false);
    config.set_str(ConfigKey::TsServerCommand, command);
    let (session, _events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_some(), "the value of tsserver_command is the TypeScript command");
    let diagnostics = config_diagnostics(&drain(&session));
    assert!(
        diagnostics.iter().any(|(level, text)| *level == 1 && text.contains("tsserver_command") && text.contains("typescript_command")),
        "expected a WARNING telling to rename tsserver_command to typescript_command, got {diagnostics:?}"
    );
}

/// `.../ts/<version>/node_modules/.bin`, where TypeScript 6 is installed next to TypeScript 7.
fn typescript6_bin(command: &str) -> Option<PathBuf> {
    if let Ok(bin) = std::env::var("TYPESCRIPT6_BIN") {
        return Some(PathBuf::from(bin));
    }
    let ts_root = Path::new(command).parent()?.parent()?.parent()?.parent()?;
    let bin = ts_root.join("6.0.3/node_modules/.bin");
    bin.is_dir().then_some(bin)
}

#[test]
/// A command that does not speak LSP (the `tsserver` of TypeScript 6, the `tsc` of TypeScript 6, which has no
/// `--lsp`) leaves JavaScript features off and says OdooLS needs TypeScript 7.1 or later.
fn test_typescript_that_does_not_speak_lsp() {
    let Some(command) = typescript_or_skip("test_typescript_that_does_not_speak_lsp") else { return };
    let Some(bin) = typescript6_bin(&command) else {
        eprintln!("skipping test_typescript_that_does_not_speak_lsp: no TypeScript 6 next to {command}");
        return;
    };
    let _guard = one_at_a_time();
    for old in ["tsserver", "tsc"] {
        let old_command = bin.join(old).sanitize();
        let started = Instant::now();
        let (mut odoo, config) = common::setup_server_with_typescript(false, &old_command);
        let (session, _events) = common::create_init_session_with_typescript(&mut odoo, config);
        assert!(session.sync_odoo.tsserver_bridge.is_none(), "{old_command} is no LSP server: no bridge");
        // TypeScript 6's tsserver neither answers nor exits: it is refused by its name, without the handshake
        let limit = if old == "tsserver" { Duration::from_secs(5) } else { Duration::from_secs(60) };
        assert!(started.elapsed() < limit, "{old_command}: the start must give up within {limit:?}, took {:?}", started.elapsed());
        let diagnostics = config_diagnostics(&drain(&session));
        assert!(
            diagnostics.iter().any(|(_, text)| text.contains("TypeScript 7") && text.contains("7.1")),
            "{old_command}: expected a config diagnostic saying OdooLS needs TypeScript 7.1 or later, got {diagnostics:?}"
        );
    }
}

#[test]
/// TypeScript 7.0 works but lacks import-statement completion: the bridge starts, with a WARNING naming 7.1.
/// With the default TypeScript (7.1 or later) there is no such warning.
fn test_typescript_7_0_starts_with_a_version_warning() {
    let Some(command) = typescript_or_skip("test_typescript_7_0_starts_with_a_version_warning") else { return };
    let Some(ts70) = Path::new(&command).parent().and_then(Path::parent).and_then(Path::parent).and_then(Path::parent)
        .map(|root| root.join("7.0.2/node_modules/.bin/tsc")).filter(|p| p.is_file()) else {
        eprintln!("skipping test_typescript_7_0_starts_with_a_version_warning: no TypeScript 7.0.2 next to {command}");
        return;
    };
    let _guard = one_at_a_time();
    let version_warning = |command: &str| {
        let (mut odoo, config) = common::setup_server_with_typescript(false, command);
        let (session, _events) = common::create_init_session_with_typescript(&mut odoo, config);
        assert!(session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start with {command}");
        config_diagnostics(&drain(&session)).into_iter().find(|(_, text)| text.contains("7.1"))
    };
    let (level, text) = version_warning(&ts70.sanitize()).expect("a config diagnostic mentioning 7.1 for TypeScript 7.0.2");
    assert_eq!(level, 1, "a WARNING, got level {level}: {text}");
    assert!(text.to_lowercase().contains("import"), "the warning says what is missing (import-statement completion): {text}");
    if Path::new(&command) != ts70 {
        let current = version_warning(&command);
        assert!(current.is_none(), "no version warning for the default TypeScript, got {current:?}");
    }
}

#[test]
/// An empty command disables TypeScript: no bridge, and no complaint.
fn test_empty_typescript_command_disables_typescript() {
    let _guard = one_at_a_time();
    let (mut odoo, config) = common::setup_server_with_typescript(false, "");
    let (session, _events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_none());
    let diagnostics = config_diagnostics(&drain(&session));
    assert!(diagnostics.is_empty(), "the user disabled TypeScript on purpose, got {diagnostics:?}");
}

// — project file —

/// Every `tsconfig.json` of the cache directory of odoo-ls (any depth) that names `needle`.
fn tsconfigs_naming(needle: &str) -> Vec<(PathBuf, serde_json::Value)> {
    fn walk(dir: &Path, depth: usize, needle: &str, found: &mut Vec<(PathBuf, serde_json::Value)>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 5 {
                    walk(&path, depth + 1, needle, found);
                }
            } else if path.file_name().is_some_and(|name| name == "tsconfig.json")
                && let Ok(text) = fs::read_to_string(&path)
                && text.contains(needle)
                && let Ok(json) = serde_json::from_str(&text)
            {
                found.push((path, json));
            }
        }
    }
    let mut found = vec![];
    if let Some(cache) = odoo_ls_cache_dir("") {
        walk(&cache, 0, needle, &mut found);
    }
    found
}

/// Every file under `dir`, with its modification time.
fn snapshot(dir: &Path) -> Vec<(PathBuf, SystemTime)> {
    let mut files = vec![];
    let mut todo = vec![dir.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                todo.push(path);
            } else {
                files.push((path.clone(), entry.metadata().unwrap().modified().unwrap()));
            }
        }
    }
    files.sort();
    files
}

#[test]
/// TypeScript's project is a virtual document the bridge sends (`/odoo-ls.tsconfig.json`): the aliases of
/// `generate_paths_map` resolve, our `checkJs` reports, and nothing is written for it, neither under the addons
/// paths nor as a `tsconfig.json` in the cache directory.
fn test_project_is_virtual_and_works() {
    let Some(command) = typescript_or_skip("test_project_is_virtual_and_works") else { return };
    let _guard = one_at_a_time();
    let addons = TempDir::new().unwrap();
    write_module(addons.path(), "ts7_probe_b", "", &[("b.js", "export function farB() {\n    return 1;\n}\n")]);
    write_module(addons.path(), "ts7_probe_a", "'ts7_probe_b'", &[(
        "a.js",
        "import { farB } from \"@ts7_probe_b/b\";\n/** @type {number} */\nexport const n = \"text\";\nexport const t = farB();\n",
    )]);
    let before = snapshot(addons.path());
    let expected = generate_paths_map(&[addons.path().to_path_buf()]);
    assert!(expected.contains_key("@ts7_probe_b/*"), "the fixture must give an alias: {expected:?}");

    let (mut odoo, mut config) = common::setup_server_with_typescript(false, &command);
    config.set_string_list(ConfigKey::AddonsPaths, [addons.path().sanitize()]);
    config.set_bool(ConfigKey::TsCheck, true);
    let (mut session, events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start");
    session.sync_odoo.encoding = PositionEncoding::Utf16;
    let a_path = addons.path().join("ts7_probe_a/static/src/a.js");
    let a = TsFile::at(&a_path.sanitize(), &fs::read_to_string(&a_path).unwrap());
    a.open(&mut session);

    let b_path = addons.path().join("ts7_probe_b/static/src/b.js").sanitize();
    let found = a.definitions(&mut session, "import { |farB }");
    assert!(found.iter().any(|(path, line, _)| *path == b_path && *line == 0), "`@ts7_probe_b/b` must resolve to {b_path}, got {found:?}");
    let seen = pump(&mut session, &events, Duration::from_secs(60), |seen| has(seen, &a.path, DiagnosticSource::JS_TSSERVER_SEMANTIC, 2322));
    assert!(has(&seen, &a.path, DiagnosticSource::JS_TSSERVER_SEMANTIC, 2322), "checkJs of the project must report TS2322");

    assert_eq!(snapshot(addons.path()), before, "nothing may be written (or touched) under the addons paths");
    let unique = addons.path().sanitize();
    assert!(tsconfigs_naming(&unique).is_empty(), "the project is virtual: no tsconfig.json naming {unique} may be written under the cache directory");
}

// — diagnostics —

#[test]
/// A syntax error and a type error of opened JS files are published with the syntax / semantic sources, at the
/// right (UTF-16, 0-based) positions; fixing the file refreshes them.
fn test_diagnostics_of_opened_files() {
    let Some(command) = typescript_or_skip("test_diagnostics_of_opened_files") else { return };
    let _guard = one_at_a_time();
    start_standalone!(command, odoo, session, events);
    let dir = TempDir::new().unwrap();
    // the emoji is two UTF-16 units: the `;` that ends the broken statement is at column 24
    let mut syntax = TsFile::write(dir.path(), "syntax.js", "const s = \"😊\"; let x = ;\n");
    let semantic = TsFile::write(dir.path(), "semantic.js", "/** @type {number} */\nexport const n = \"text\";\n");
    syntax.open(&mut session);
    semantic.open(&mut session);

    let seen = pump(&mut session, &events, Duration::from_secs(60), |seen| {
        has(seen, &syntax.path, DiagnosticSource::JS_TSSERVER_SYNTAX, 1109)
            && has(seen, &semantic.path, DiagnosticSource::JS_TSSERVER_SEMANTIC, 2322)
    });
    let syntax_diag = seen.iter().filter(|s| s.file == syntax.path && s.level == DiagnosticSource::JS_TSSERVER_SYNTAX)
        .find_map(|s| s.item(1109)).expect("the syntax error (TS1109) of syntax.js, published as a syntax diagnostic");
    assert_eq!((syntax_diag.start, syntax_diag.end), ((0, 24), (0, 25)));
    assert_eq!(syntax_diag.severity, DiagnosticSeverity::ERROR);
    assert_eq!(syntax_diag.message, "Expression expected.");
    let semantic_diag = seen.iter().filter(|s| s.file == semantic.path && s.level == DiagnosticSource::JS_TSSERVER_SEMANTIC)
        .find_map(|s| s.item(2322)).expect("the type error (TS2322) of semantic.js, published as a semantic diagnostic");
    assert_eq!((semantic_diag.start, semantic_diag.end), ((1, 13), (1, 14)));
    assert_eq!(semantic_diag.severity, DiagnosticSeverity::ERROR);
    assert!(semantic_diag.message.contains("not assignable to type 'number'"), "{}", semantic_diag.message);
    // a syntax error is no semantic one, and the other way round
    assert!(!has(&seen, &syntax.path, DiagnosticSource::JS_TSSERVER_SEMANTIC, 1109));
    assert!(!has(&seen, &semantic.path, DiagnosticSource::JS_TSSERVER_SYNTAX, 2322));

    // what the client gets: the diagnostics of the file, with the server's own
    // (the syntax error of syntax.js is also OXC's, which the client sees under its own code)
    let published = drain(&session).into_iter().filter_map(|message| match message {
        Message::Notification(n) if n.method == "textDocument/publishDiagnostics" => {
            serde_json::from_value::<lsp_types::PublishDiagnosticsParams>(n.params).ok()
        }
        _ => None,
    }).rfind(|params| FileMgr::uri2pathname(params.uri.as_str()) == semantic.path).expect("diagnostics published for semantic.js");
    let published_diag = published.diagnostics.iter()
        .find(|d| matches!(&d.code, Some(lsp_types::NumberOrString::String(code)) if code.ends_with("2322")))
        .unwrap_or_else(|| panic!("no TS2322 in {:?}", published.diagnostics));
    assert_eq!(published_diag.range.start, Position::new(1, 13));
    assert_eq!(published_diag.range.end, Position::new(1, 14));
    assert_eq!(published_diag.severity, Some(DiagnosticSeverity::ERROR));

    // fix the file: a later answer for it no longer has the error
    syntax.replace(&mut session, 2, "const s = \"😊\"; let x = 1;\n");
    let after = pump(&mut session, &events, Duration::from_secs(60), |seen| {
        seen.iter().any(|s| s.file == syntax.path && s.level == DiagnosticSource::JS_TSSERVER_SYNTAX)
    });
    let last = after.iter().rev().find(|s| s.file == syntax.path && s.level == DiagnosticSource::JS_TSSERVER_SYNTAX)
        .expect("the syntax diagnostics of syntax.js must be sent again after the change");
    assert!(last.item(1109).is_none(), "the fixed file still has TS1109: {:?}", last.items.iter().map(|i| &i.message).collect::<Vec<_>>());
}

#[test]
/// What TypeScript only suggests (an unused declaration, TS6133, severity hint) is published as a suggestion.
fn test_suggestions_have_their_own_source() {
    let Some(command) = typescript_or_skip("test_suggestions_have_their_own_source") else { return };
    let _guard = one_at_a_time();
    start_standalone!(command, odoo, session, events);
    let dir = TempDir::new().unwrap();
    let file = TsFile::write(dir.path(), "unused.js", "export function f() {\n    const unused = 1;\n}\n");
    file.open(&mut session);
    let seen = pump(&mut session, &events, Duration::from_secs(60), |seen| {
        has(seen, &file.path, DiagnosticSource::JS_TSSERVER_SUGGESTION, 6133)
    });
    let item = seen.iter().filter(|s| s.file == file.path && s.level == DiagnosticSource::JS_TSSERVER_SUGGESTION)
        .find_map(|s| s.item(6133)).expect("TS6133 as a suggestion diagnostic");
    assert_eq!(item.severity, DiagnosticSeverity::HINT);
    assert_eq!((item.start, item.end), ((1, 10), (1, 16)));
    assert!(!has(&seen, &file.path, DiagnosticSource::JS_TSSERVER_SEMANTIC, 6133));
}

// — document symbols and semantic tokens —

const OUTLINE: &str = "export class Foo {\n    bar = 1;\n    baz(x) { return x + this.bar; }\n}\nexport function helper(a) { return a; }\nexport const value = helper(1);\n";

fn symbol<'a>(symbols: &'a [DocumentSymbol], name: &str) -> &'a DocumentSymbol {
    symbols.iter().find(|s| s.name == name).unwrap_or_else(|| panic!("no symbol {name} in {:?}", symbols.iter().map(|s| &s.name).collect::<Vec<_>>()))
}

#[test]
/// The outline of a JS file is TypeScript's: names, kinds, nesting, ranges.
fn test_document_symbols_come_from_typescript() {
    let Some(command) = typescript_or_skip("test_document_symbols_come_from_typescript") else { return };
    let _guard = one_at_a_time();
    start_standalone!(command, odoo, session, events);
    let dir = TempDir::new().unwrap();
    let file = TsFile::write(dir.path(), "outline.js", OUTLINE);
    file.open(&mut session);
    let _ = &events;
    let file_info = session.file_mgr().get_file_info(&file.path).expect("file info of the opened file");
    let Some(DocumentSymbolResponse::Nested(symbols)) = DocumentSymbolFeature::get_symbols(&mut session, file_info) else {
        panic!("no document symbols for a JS file with a class and two declarations");
    };
    assert_eq!(symbols.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Foo", "helper", "value"]);
    let foo = symbol(&symbols, "Foo");
    assert_eq!(foo.kind, SymbolKind::CLASS);
    assert_eq!((foo.range.start, foo.range.end), (Position::new(0, 0), Position::new(3, 1)));
    assert_eq!((foo.selection_range.start, foo.selection_range.end), (Position::new(0, 13), Position::new(0, 16)));
    let members = foo.children.as_deref().expect("the members of Foo");
    assert_eq!(members.iter().map(|s| (s.name.as_str(), s.kind)).collect::<Vec<_>>(), [("bar", SymbolKind::PROPERTY), ("baz", SymbolKind::METHOD)]);
    assert_eq!(members[1].selection_range.start, Position::new(2, 4));
    let helper = symbol(&symbols, "helper");
    assert_eq!(helper.kind, SymbolKind::FUNCTION);
    assert_eq!(helper.selection_range.start, Position::new(4, 16));
    assert_eq!(symbol(&symbols, "value").kind, SymbolKind::VARIABLE);
}

#[test]
/// The semantic tokens of a JS file are TypeScript's, in the legend the server advertises.
fn test_semantic_tokens_come_from_typescript() {
    let Some(command) = typescript_or_skip("test_semantic_tokens_come_from_typescript") else { return };
    let _guard = one_at_a_time();
    start_standalone!(command, odoo, session, events);
    let dir = TempDir::new().unwrap();
    let file = TsFile::write(dir.path(), "outline.js", OUTLINE);
    file.open(&mut session);
    let _ = &events;
    let found = file.semantic_tokens(&mut session);
    for (what, token) in expected_outline_tokens(0) {
        assert!(found.contains(&token), "no token for {what}: expected {token:?} (line, start, length, type, modifiers) in {found:?}");
    }
}

/// The tokens of [`OUTLINE`] in the server's legend, the whole text moved down by `lines`.
type Token = (u32, u32, u32, u32, u32);

fn expected_outline_tokens(lines: u32) -> Vec<(&'static str, Token)> {
    let legend = SemanticTokensFeature::legend();
    let type_index = |name: &str| legend.token_types.iter().position(|t| t.as_str() == name).unwrap_or_else(|| panic!("{name} not in the legend")) as u32;
    let modifier_bit = |name: &str| 1u32 << legend.token_modifiers.iter().position(|m| m.as_str() == name).unwrap_or_else(|| panic!("{name} not in the legend")) as u32;
    let declaration = modifier_bit("declaration");
    let readonly = modifier_bit("readonly");
    let l = lines;
    vec![
        ("Foo", (l, 13, 3, type_index("class"), declaration)),
        ("bar", (l + 1, 4, 3, type_index("property"), declaration)),
        ("baz", (l + 2, 4, 3, type_index("method"), declaration)),
        ("x parameter", (l + 2, 8, 1, type_index("parameter"), declaration)),
        ("x use", (l + 2, 20, 1, type_index("parameter"), 0)),
        ("this.bar", (l + 2, 29, 3, type_index("property"), 0)),
        ("helper", (l + 4, 16, 6, type_index("function"), declaration)),
        ("a parameter", (l + 4, 23, 1, type_index("parameter"), declaration)),
        ("a use", (l + 4, 35, 1, type_index("parameter"), 0)),
        ("value", (l + 5, 13, 5, type_index("variable"), declaration | readonly)),
        ("helper call", (l + 5, 21, 6, type_index("function"), 0)),
    ]
}

#[test]
/// B1: after an incremental edit that inserts a line above, the tokens are those of the new text.
fn test_semantic_tokens_after_a_ranged_edit() {
    let Some(command) = typescript_or_skip("test_semantic_tokens_after_a_ranged_edit") else { return };
    let _guard = one_at_a_time();
    start_standalone!(command, odoo, session, events);
    let dir = TempDir::new().unwrap();
    let file = TsFile::write(dir.path(), "outline.js", OUTLINE);
    file.open(&mut session);
    let _ = &events;
    let before = file.semantic_tokens(&mut session);
    assert!(before.contains(&expected_outline_tokens(0)[0].1), "tokens right after the open: {before:?}");
    file.insert_at(&mut session, 2, 0, 0, "// inserted above\n");
    let after = file.semantic_tokens(&mut session);
    for (what, token) in expected_outline_tokens(1) {
        assert!(after.contains(&token), "after a ranged edit adding a line on top, no token for {what}: expected {token:?} in {after:?}");
    }
    // a second edit, before the tokens of a line: a comment goes in front of `baz(x) { return x + this.bar; }`
    // (valid code: every token of the line moves right by 10 columns)
    file.insert_at(&mut session, 3, 3, 4, "/* pad */ ");
    let again = file.semantic_tokens(&mut session);
    for (what, token) in expected_outline_tokens(1) {
        let expected = if token.0 == 3 { (token.0, token.1 + 10, token.2, token.3, token.4) } else { token };
        assert!(again.contains(&expected), "after a second ranged edit inside line 3, no token for {what}: expected {expected:?} in {again:?}");
    }
}

// — files changed on disk —

#[test]
/// H1: TypeScript does not watch files: a closed root changed (then deleted) on disk is reported by the server's
/// watched-files / delete handling, and the open importer's diagnostics follow.
fn test_closed_root_changed_on_disk_reaches_the_open_importer() {
    let Some(command) = typescript_or_skip("test_closed_root_changed_on_disk_reaches_the_open_importer") else { return };
    let _guard = one_at_a_time();
    start_standalone!(command, odoo, session, events);
    let dir = TempDir::new().unwrap();
    let b = TsFile::write(dir.path(), "b.js", "export function far() {}\n");
    let mut a = TsFile::write(dir.path(), "a.js", "import { far } from \"./b.js\";\nfar();\n");
    a.open(&mut session);
    let first = pump(&mut session, &events, Duration::from_secs(60), |seen| seen.iter().any(|s| s.file == a.path));
    assert!(first.iter().all(|s| s.file != a.path || s.item(2554).is_none()), "no arity error yet");

    // wait for the answer for `code` in a.js, nudging TypeScript once (a no-op edit) if the server did not
    let mut version = 1;
    let mut answer_for = |session: &mut SessionInfo, a: &mut TsFile, code: u32| -> bool {
        let path = a.path.clone();
        let found = |seen: &[Seen]| seen.iter().any(|s| s.file == path && s.item(code).is_some());
        if found(&pump(session, &events, Duration::from_secs(8), |seen| found(seen))) {
            return true;
        }
        version += 1;
        let text = format!("{}\n", a.content.trim_end());
        a.replace(session, version, &text);
        found(&pump(session, &events, Duration::from_secs(30), |seen| found(seen)))
    };

    // 1. b.js changes on disk: `far` now needs an argument
    fs::write(&b.path, "/** @param {number} x */\nexport function far(x) { return x; }\n").unwrap();
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams {
        changes: vec![FileEvent { uri: b.uri.clone(), typ: FileChangeType::CHANGED }],
    });
    assert!(answer_for(&mut session, &mut a, 2554), "b.js changed on disk: a.js must get TS2554 (Expected 1 arguments)");

    // 2. b.js is deleted
    fs::remove_file(&b.path).unwrap();
    Odoo::handle_did_delete(&mut session, DeleteFilesParams { files: vec![FileDelete { uri: b.uri.to_string() }] });
    assert!(answer_for(&mut session, &mut a, 2307), "b.js deleted: a.js must get TS2307 (Cannot find module)");
}

// — cleanup of project directories —

fn ts_projects_dir() -> PathBuf {
    odoo_ls_cache_dir("ts-projects").expect("a cache directory")
}

#[test]
/// M1: a bridge leaves nothing behind in the cache directory: no project directory while it runs (the config is
/// virtual), none after it is dropped.
fn test_bridge_leaves_nothing_in_ts_projects() {
    let Some(command) = typescript_or_skip("test_bridge_leaves_nothing_in_ts_projects") else { return };
    let _guard = one_at_a_time();
    let mine = |name: &str| name.starts_with(&format!("{}-", std::process::id()));
    let own_dirs = || -> Vec<String> {
        fs::read_dir(ts_projects_dir()).into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().to_str().map(str::to_string)).filter(|n| mine(n)).collect()
    };
    let before = own_dirs();
    let (mut odoo, config) = common::setup_server_with_typescript(false, &command);
    let (session, _events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_some());
    assert_eq!(own_dirs(), before, "a running bridge creates no ts-projects directory of this process");
    session.sync_odoo.tsserver_bridge = None;
    assert_eq!(own_dirs(), before, "nothing is left in ts-projects after the bridge is dropped");
}

#[cfg(target_os = "linux")]
#[test]
/// M1: starting a bridge removes the project directories of processes that no longer exist, and only those.
fn test_project_dirs_of_dead_processes_are_removed_at_start() {
    let Some(command) = typescript_or_skip("test_project_dirs_of_dead_processes_are_removed_at_start") else { return };
    let _guard = one_at_a_time();
    let dead_pid = (4_100_000u32..4_194_000).rev().find(|pid| !Path::new(&format!("/proc/{pid}")).exists()).expect("a free pid");
    let base = ts_projects_dir();
    let dead = base.join(format!("{dead_pid}-0"));
    let live = base.join(format!("{}-999999", std::process::id()));
    let unrelated = base.join("not-a-project-dir");
    for dir in [&dead, &live, &unrelated] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("tsconfig.json"), "{}").unwrap();
    }
    let (mut odoo, config) = common::setup_server_with_typescript(false, &command);
    let (session, _events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_some());
    let (dead_left, live_left, unrelated_left) = (dead.exists(), live.exists(), unrelated.exists());
    let _ = fs::remove_dir_all(&dead);
    let _ = fs::remove_dir_all(&live);
    let _ = fs::remove_dir_all(&unrelated);
    assert!(!dead_left, "the directory of the dead process {dead_pid} must be removed at start");
    assert!(live_left, "the directory of a live process must stay");
    assert!(unrelated_left, "a directory that is no `<pid>-<n>` must stay");
}

// — a TypeScript that dies —

/// Pids of the `--lsp` processes started by this test process, whatever the depth (a wrapper may start the real one).
#[cfg(target_os = "linux")]
fn lsp_descendants() -> Vec<u32> {
    let mut parent_of = std::collections::HashMap::new();
    let mut lsp = std::collections::HashSet::new();
    for entry in fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        let Some(after) = stat.rsplit_once(')').map(|(_, rest)| rest) else { continue };
        let Some(ppid) = after.split_whitespace().nth(1).and_then(|p| p.parse::<u32>().ok()) else { continue };
        parent_of.insert(pid, ppid);
        if fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| String::from_utf8_lossy(&c).contains("--lsp")) {
            lsp.insert(pid);
        }
    }
    let me = std::process::id();
    let descends = |mut pid: u32| {
        while let Some(&ppid) = parent_of.get(&pid) {
            if ppid == me { return true; }
            if ppid <= 1 { return false; }
            pid = ppid;
        }
        false
    };
    lsp.into_iter().filter(|pid| descends(*pid)).collect()
}

#[cfg(target_os = "linux")]
#[test]
/// A TypeScript killed in mid-session is started again and answers with the text of the editor. The third death in five
/// minutes is the last: the requests that follow answer nothing at once, they do not wait.
fn test_typescript_killed_mid_session_is_started_again_twice() {
    let Some(command) = typescript_or_skip("test_typescript_killed_mid_session_is_started_again_twice") else { return };
    // the other test of this file that runs TypeScript holds this lock too, so the only `--lsp` process is ours
    let _guard = one_at_a_time();
    start_standalone!(command, odoo, session, events);
    let dir = TempDir::new().unwrap();
    let file = TsFile::write(dir.path(), "outline.js", OUTLINE);
    file.open(&mut session);
    let _ = &events;
    let file_info = session.file_mgr().get_file_info(&file.path).expect("file info");
    assert!(matches!(DocumentSymbolFeature::get_symbols(&mut session, file_info), Some(DocumentSymbolResponse::Nested(_))), "TypeScript works before the kill");
    let kill = || {
        let victims = lsp_descendants();
        assert!(!victims.is_empty(), "no --lsp process of this test found");
        for pid in &victims {
            let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
        }
        std::thread::sleep(Duration::from_millis(300));
    };

    for death in 1..=2 {
        kill();
        let symbols = DocumentSymbolFeature::get_symbols(&mut session, file_info);
        assert!(matches!(symbols, Some(DocumentSymbolResponse::Nested(_))), "death {death}: TypeScript was not started again, got {symbols:?}");
        let hover = session.sync_odoo.tsserver_bridge.as_mut().and_then(|bridge| bridge.get_hover(&file.path, 0, 14));
        assert!(hover.is_some(), "death {death}: no hover after the restart");
    }

    kill();
    let started = Instant::now();
    let symbols = DocumentSymbolFeature::get_symbols(&mut session, file_info);
    let hover = session.sync_odoo.tsserver_bridge.as_mut().and_then(|bridge| bridge.get_hover(&file.path, 0, 14));
    let tokens = file.semantic_tokens_or_empty(&mut session);
    let definitions = file.definitions(&mut session, "this.|bar");
    let elapsed = started.elapsed();
    assert!(symbols.is_none(), "no symbols from a TypeScript that was given up, got {symbols:?}");
    assert!(hover.is_none(), "no hover from a TypeScript that was given up, got {hover:?}");
    assert!(tokens.is_empty(), "no TypeScript tokens from a TypeScript that was given up, got {tokens:?}");
    assert!(definitions.is_empty(), "no definition of `this.bar` from a TypeScript that was given up, got {definitions:?}");
    assert!(elapsed < Duration::from_secs(2), "four requests to a TypeScript that was given up took {elapsed:?}");
    assert!(lsp_descendants().is_empty(), "a TypeScript process runs after it was given up");
    // edits keep working (and keep not blocking)
    let started = Instant::now();
    file.insert_at(&mut session, 2, 0, 0, "// x\n");
    assert!(started.elapsed() < Duration::from_secs(2), "a change sent to a TypeScript that was given up took {:?}", started.elapsed());
}

// — with Odoo —

fn community_path() -> PathBuf {
    PathBuf::from(std::env::var("COMMUNITY_PATH").expect("setup_server checked it already"))
}

const GREETING: &[&str] = &["tests", "data", "addons", "module_owl", "static", "src", "greeting"];

fn module_owl_file(name: &str) -> TsFile {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for part in GREETING {
        path = path.join(part);
    }
    let path = path.join(name).sanitize();
    let content = fs::read_to_string(&path).unwrap();
    TsFile::at(&path, &content)
}

#[test]
/// One session with Odoo: the cases below share its start.
fn test_typescript_bridge_with_odoo() {
    let Some(command) = typescript_or_skip("test_typescript_bridge_with_odoo") else { return };
    let _guard = one_at_a_time();

    let addons = TempDir::new().unwrap();
    let module = |name: &str, depends: &str, files: &[&str]| {
        let assets = files.iter().map(|f| format!("'{name}/static/src/{f}'")).collect::<Vec<_>>().join(", ");
        addons.child(format!("{name}/__manifest__.py")).write_str(&format!(
            "{{'name': '{name}', 'version': '1.0', 'depends': [{depends}], 'assets': {{'web.assets_backend': [{assets}]}}, 'installable': True}}\n"
        )).unwrap();
        addons.child(format!("{name}/__init__.py")).touch().unwrap();
    };
    module("ts7_far", "", &["far.js", "far_two.js", "control.js"]);
    module("ts7_late", "'ts7_far'", &["late.js", "auto.js"]);
    TsFile::write(addons.path(), "ts7_far/static/src/far.js", "export function farAway() {\n    return 1;\n}\n");
    TsFile::write(addons.path(), "ts7_far/static/src/control.js", "export function ts7ControlHelper() {}\n");
    // a package with types in a node_modules: TypeScript offers it as an auto-import with the bare specifier `ts7pkg`
    TsFile::write(addons.path(), "package.json", "{\"dependencies\": {\"ts7pkg\": \"1.0.0\"}}\n");
    TsFile::write(addons.path(), "node_modules/ts7pkg/package.json", "{\"name\": \"ts7pkg\", \"version\": \"1.0.0\", \"main\": \"index.js\", \"types\": \"index.d.ts\"}\n");
    TsFile::write(addons.path(), "node_modules/ts7pkg/index.d.ts", "export declare function ts7PackageHelper(): void;\n");
    TsFile::write(addons.path(), "node_modules/ts7pkg/index.js", "export function ts7PackageHelper() {}\n");
    let auto = TsFile::write(addons.path(), "ts7_late/static/src/auto.js", "export const a = ts7P;\nexport const b = ts7C;\nexport class Loud {\n    /**\n     * Shouts **loudly**.\n     * @param {string} s the `text` to shout\n     */\n    shoutLoud(s) { return s; }\n    run() { return this.shoutLo; }\n}\n");
    let mut late = TsFile::write(addons.path(), "ts7_late/static/src/late.js", "import { farAway } from \"@ts7_far/far\";\nexport const late = farAway();\n");

    let (mut odoo, mut config) = common::setup_server_with_typescript(true, &command);
    config.set_string_list(ConfigKey::AddonsPaths, [
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons").sanitize(),
        addons.path().sanitize(),
    ]);
    config.set_bool(ConfigKey::TsCheck, true);
    odoo.file_mgr.add_workspace_folder(S!("ts7_addons"), FileMgr::pathname2uri(&addons.path().sanitize()));
    // the Odoo tree and the tests' addons are not ours to write in
    let guarded: Vec<PathBuf> = [
        community_path(),
        community_path().join("addons"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons"),
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_owl"),
    ].into_iter().flat_map(|dir| ["tsconfig.json", "jsconfig.json"].map(|name| dir.join(name))).collect();
    let modified = |path: &Path| fs::metadata(path).and_then(|m| m.modified()).ok();
    let before: Vec<Option<SystemTime>> = guarded.iter().map(|p| modified(p)).collect();

    let (mut session, events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start with TYPESCRIPT_COMMAND={command:?}");
    session.sync_odoo.encoding = PositionEncoding::Utf16;

    run_no_fail_fast([0usize, 1, 2, 3, 4], |case| match case {
        0 => owl_virtual_docs_publish_no_diagnostics(&mut session, &events),
        1 => a_root_added_after_start_is_seen(&mut session, &mut late, addons.path()),
        2 => auto_import_from_node_modules_is_dropped(&mut session, &auto),
        3 => completion_documentation_keeps_its_markup(&mut session, &auto),
        _ => {
            let after: Vec<Option<SystemTime>> = guarded.iter().map(|p| modified(p)).collect();
            assert_eq!(after, before, "tsconfig.json / jsconfig.json of {guarded:?} must not be written");
        }
    });
}

/// A template's virtual document is TypeScript's business only: no diagnostic of it reaches the client,
/// though its expression has an error (`this.doesNotExist`) that TypeScript sees.
fn owl_virtual_docs_publish_no_diagnostics(session: &mut SessionInfo, events: &Receiver<ThreadMessage>) {
    let js = module_owl_file("greeting.js");
    let xml = module_owl_file("greeting.xml");
    let broken_xml = xml.content.replace("this.title", "this.doesNotExist");
    assert_ne!(broken_xml, xml.content);
    // a file with a known error, so that this test knows TypeScript has answered
    let dir = TempDir::new().unwrap();
    let sentinel = TsFile::write(dir.path(), "sentinel.js", "let x = ;\n");
    js.open(session);
    xml.open_with(session, &broken_xml);
    sentinel.open(session);
    let seen = pump(session, events, Duration::from_secs(60), |seen| {
        has(seen, &sentinel.path, DiagnosticSource::JS_TSSERVER_SYNTAX, 1109)
    });
    assert!(has(&seen, &sentinel.path, DiagnosticSource::JS_TSSERVER_SYNTAX, 1109), "TypeScript never answered for the sentinel");
    // give TypeScript time to (wrongly) report the virtual docs, which are checked after the open files
    let later = pump(session, events, Duration::from_secs(3), |_| false);
    for diagnostics in seen.iter().chain(later.iter()) {
        assert!(
            !diagnostics.file.contains("__ols_") && !diagnostics.file.ends_with(".xml"),
            "diagnostics published for a virtual document: {}",
            diagnostics.file
        );
    }
    // nothing about the virtual docs reached the client either
    for message in drain(session) {
        if let Message::Notification(n) = message && n.method == "textDocument/publishDiagnostics" {
            let uri = n.params["uri"].as_str().unwrap_or_default().to_string();
            assert!(!uri.contains("__ols_"), "published for a virtual document: {uri}");
        }
    }
}

/// A file opened after the start, of a module the first project knows nothing about, gets its imports resolved
/// at the very next request: the project took the new roots (and, after a new file, the changed project).
fn a_root_added_after_start_is_seen(session: &mut SessionInfo, late: &mut TsFile, addons: &Path) {
    // the first project: one file of another module
    module_owl_file("utils.js").open(session);
    late.open(session);
    let far = addons.join("ts7_far/static/src/far.js").sanitize();
    let at_import = late.definitions(session, "import { |farAway }");
    assert!(at_import.iter().any(|(path, line, _)| *path == far && *line == 0), "import {{ farAway }} -> {far}, got {at_import:?}");
    let at_call = late.definitions(session, "export const late = |farAway()");
    assert!(at_call.iter().any(|(path, _, _)| *path == far), "farAway() -> {far}, got {at_call:?}");

    // a file created after the start, in a module whose files the project already holds
    let far_two = TsFile::write(addons, "ts7_far/static/src/far_two.js", "export const second = 2;\n");
    Odoo::handle_did_create(session, lsp_types::CreateFilesParams {
        files: vec![lsp_types::FileCreate { uri: far_two.uri.to_string() }],
    });
    late.replace(session, 2, "import { farAway } from \"@ts7_far/far\";\nimport { second } from \"@ts7_far/far_two\";\nexport const late = farAway() + second;\n");
    let at_second = late.definitions(session, "import { |second }");
    assert!(at_second.iter().any(|(path, _, _)| *path == far_two.path), "import {{ second }} -> {}, got {at_second:?}", far_two.path);
}

/// L1: TypeScript offers an export of a package of `node_modules` with the bare specifier of the package, which no
/// alias covers and Odoo's loader cannot resolve: the entry is dropped, like those of any file outside the aliases.
/// (The control, an export of a module of the addons, is offered: the request is answered at all.)
fn auto_import_from_node_modules_is_dropped(session: &mut SessionInfo, auto: &TsFile) {
    auto.open(session);
    let control = auto.completions(session, "export const b = ts7C|;");
    assert!(control.iter().any(|i| i.label == "ts7ControlHelper"), "the control auto-import of module ts7_far is missing: {:?}", control.iter().map(|i| &i.label).take(10).collect::<Vec<_>>());
    let package = auto.completions(session, "export const a = ts7P|;");
    assert!(
        package.iter().all(|i| i.label != "ts7PackageHelper"),
        "an auto-import from node_modules (`import {{ ts7PackageHelper }} from \"ts7pkg\"`) cannot be resolved by Odoo and must be dropped"
    );
}

/// M2: the documentation of a resolved completion keeps TypeScript's markup kind (markdown), not plain text.
fn completion_documentation_keeps_its_markup(session: &mut SessionInfo, auto: &TsFile) {
    auto.open(session);
    let item = auto.completions(session, "return this.shoutLo|;").into_iter().find(|i| i.label == "shoutLoud")
        .expect("shoutLoud among the completions");
    let resolved = Odoo::handle_completion_resolve(session, item).expect("resolve failed");
    match resolved.documentation {
        Some(Documentation::MarkupContent(markup)) => {
            assert_eq!(markup.kind, MarkupKind::Markdown, "TypeScript sends markdown, got {markup:?}");
            assert!(markup.value.contains("loudly"), "{markup:?}");
        }
        other => panic!("the documentation must be a MarkupContent of kind markdown, got {other:?}"),
    }
}

// — a jsconfig.json / tsconfig.json of the user above the files —

/// What `addons/web/tooling/_jsconfig.json` of Odoo is, shortened: `moduleResolution: node` and `baseUrl`
/// (TypeScript 7 removed both), `include` of every JS file, and paths of its own.
const ODOO_LIKE_JSCONFIG: &str = r#"{
    "compilerOptions": {
        "moduleResolution": "node",
        "baseUrl": ".",
        "target": "ES2022",
        "noEmit": true,
        "typeRoots": ["*/static/src/@types", "addons/web/tooling/types"],
        "paths": {"@web/*": ["addons/web/static/src/*"], "@mail/*": ["addons/mail/static/src/*"]}
    },
    "include": ["**/*.js", "**/*.ts"],
    "exclude": ["node_modules", "**/lib/owl"]
}"#;

/// A module `name` of `addons` with `depends` and the given files of `static/src` as its assets.
fn write_module(addons: &Path, name: &str, depends: &str, files: &[(&str, &str)]) {
    let assets = files.iter().map(|(f, _)| format!("'{name}/static/src/{f}'")).collect::<Vec<_>>().join(", ");
    fs::create_dir_all(addons.join(name)).unwrap();
    fs::write(addons.join(name).join("__manifest__.py"), format!(
        "{{'name': '{name}', 'version': '1.0', 'depends': [{depends}], 'assets': {{'web.assets_backend': [{assets}]}}, 'installable': True}}\n"
    )).unwrap();
    fs::write(addons.join(name).join("__init__.py"), "").unwrap();
    for (file, content) in files {
        fs::create_dir_all(addons.join(name).join("static/src").join(file).parent().unwrap()).unwrap();
        fs::write(addons.join(name).join("static/src").join(file), content).unwrap();
    }
}

#[test]
/// B2: a `jsconfig.json` (or `tsconfig.json`) the user keeps above the files — Odoo's tooling copies one into the
/// root of the repository — must not take the files away from our project: the `@module/...` aliases still
/// resolve, and our `checkJs` still reports. Nothing of ours is written in those trees.
fn test_existing_jsconfig_does_not_take_files_away() {
    let Some(command) = typescript_or_skip("test_existing_jsconfig_does_not_take_files_away") else { return };
    let _guard = one_at_a_time();

    // (tree name, root, addons path, module prefix)
    let plain = TempDir::new().unwrap();
    fs::write(plain.path().join("jsconfig.json"), "{\"compilerOptions\": {\"allowJs\": true, \"target\": \"ES2022\"}}\n").unwrap();
    let plain_addons = plain.path().to_path_buf();
    let odoo_like = TempDir::new().unwrap();
    fs::write(odoo_like.path().join("jsconfig.json"), ODOO_LIKE_JSCONFIG).unwrap();
    let odoo_like_addons = odoo_like.path().join("addons");
    let trees = [("plain jsconfig.json", plain.path().to_path_buf(), plain_addons, "ts7_pl"), ("Odoo-like jsconfig.json", odoo_like.path().to_path_buf(), odoo_like_addons, "ts7_od")];
    for (_, _, addons, prefix) in &trees {
        write_module(addons, &format!("{prefix}_b"), "", &[("b.js", "export function farB() {\n    return 1;\n}\n")]);
        write_module(addons, &format!("{prefix}_a"), &format!("'{prefix}_b'"), &[(
            "a.js",
            &format!("import {{ farB }} from \"@{prefix}_b/b\";\n/** @type {{number}} */\nexport const n = \"text\";\nexport const t = farB();\n"),
        )]);
    }
    let before: Vec<_> = trees.iter().map(|(_, root, _, _)| snapshot(root)).collect();

    let (mut odoo, mut config) = common::setup_server_with_typescript(true, &command);
    config.set_string_list(ConfigKey::AddonsPaths, std::iter::once(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons").sanitize())
        .chain(trees.iter().map(|(_, _, addons, _)| addons.sanitize())));
    config.set_bool(ConfigKey::TsCheck, true);
    for (i, (_, _, addons, _)) in trees.iter().enumerate() {
        odoo.file_mgr.add_workspace_folder(format!("ts7_b2_{i}"), FileMgr::pathname2uri(&addons.sanitize()));
    }
    let (mut session, events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start");
    session.sync_odoo.encoding = PositionEncoding::Utf16;

    run_no_fail_fast(trees.iter(), |(name, _, addons, prefix)| {
        let a_path = addons.join(format!("{prefix}_a/static/src/a.js"));
        let b_path = addons.join(format!("{prefix}_b/static/src/b.js")).sanitize();
        let a = TsFile::at(&a_path.sanitize(), &fs::read_to_string(&a_path).unwrap());
        a.open(&mut session);
        let found = a.definitions(&mut session, "import { |farB }");
        assert!(
            found.iter().any(|(path, line, _)| *path == b_path && *line == 0),
            "{name}: `@{prefix}_b/b` must still resolve to {b_path} (the file was taken by the user's config), got {found:?}"
        );
        let seen = pump(&mut session, &events, Duration::from_secs(60), |seen| has(seen, &a.path, DiagnosticSource::JS_TSSERVER_SEMANTIC, 2322));
        assert!(has(&seen, &a.path, DiagnosticSource::JS_TSSERVER_SEMANTIC, 2322), "{name}: our checkJs must report TS2322 in {}", a.path);
    });
    for ((name, root, _, _), before) in trees.iter().zip(&before) {
        assert_eq!(&snapshot(root), before, "{name}: nothing may be written (or touched) in the tree");
    }
}

// — processes —

/// Whether `pid` belongs to another living server or test run: one of its ancestors, but not this process, is one.
/// (An orphan of ours has no such ancestor, so it counts as left behind.)
#[cfg(target_os = "linux")]
fn is_of_another_server(mut pid: u32) -> bool {
    let me = std::process::id();
    while pid > 1 {
        let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
        let Some(ppid) = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1)?.parse::<u32>().ok()) else { return false };
        if ppid == me {
            return false;
        }
        let exe = fs::read_link(format!("/proc/{ppid}/exe")).unwrap_or_default();
        let name = exe.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if name.starts_with("odoo_ls_server") || name.starts_with("js-") {
            return true;
        }
        pid = ppid;
    }
    false
}

/// Pids of every process (ours and orphans, not those of another server that runs beside this test) whose command line
/// has `--lsp` and the install `root` of the TypeScript under test: the Node shim `.bin/tsc` and the native
/// `tsc --lsp` it starts.
#[cfg(target_os = "linux")]
pub(crate) fn lsp_processes_of(root: &str) -> Vec<u32> {
    let mut found = vec![];
    for entry in fs::read_dir("/proc").unwrap().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        if let Ok(cmdline) = fs::read(format!("/proc/{pid}/cmdline")) {
            let cmdline = String::from_utf8_lossy(&cmdline);
            if cmdline.contains("--lsp") && cmdline.contains(root) && !is_of_another_server(pid) {
                found.push(pid);
            }
        }
    }
    found
}

/// The install directory of the TypeScript of `command` (`.../ts/<version>`).
#[cfg(target_os = "linux")]
fn install_root(command: &str) -> String {
    Path::new(command).parent().and_then(Path::parent).and_then(Path::parent).expect("an install directory").to_string_lossy().to_string()
}

#[cfg(target_os = "linux")]
fn wait_for_no_lsp_process(root: &str, others: &[u32], limit: Duration) -> Vec<u32> {
    let deadline = Instant::now() + limit;
    loop {
        let left: Vec<u32> = lsp_processes_of(root).into_iter().filter(|pid| !others.contains(pid)).collect();
        if left.is_empty() || Instant::now() >= deadline {
            return left;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(target_os = "linux")]
#[test]
/// The bridge starts `.bin/tsc` (a Node shim) which starts the native `tsc --lsp`: dropping the bridge leaves none.
fn test_no_typescript_process_remains_after_drop() {
    let Some(command) = typescript_or_skip("test_no_typescript_process_remains_after_drop") else { return };
    let _guard = one_at_a_time();
    let root = install_root(&command);
    let others = lsp_processes_of(&root); // not ours: whatever runs (or still exits) before this test
    start_standalone!(command, odoo, session, events);
    assert!(lsp_processes_of(&root).iter().any(|pid| !others.contains(pid)), "no `--lsp` process of {root} while the bridge is up");
    session.sync_odoo.tsserver_bridge = None;
    let left = wait_for_no_lsp_process(&root, &others, Duration::from_secs(2));
    assert!(left.is_empty(), "processes left after the bridge was dropped: {left:?}");
}

#[cfg(target_os = "linux")]
#[test]
/// Only the process the bridge started (the Node shim) is killed: the native `tsc --lsp` it started must not outlive
/// the bridge.
fn test_no_typescript_process_remains_after_the_shim_was_killed() {
    let Some(command) = typescript_or_skip("test_no_typescript_process_remains_after_the_shim_was_killed") else { return };
    let _guard = one_at_a_time();
    let root = install_root(&command);
    let others = lsp_processes_of(&root); // not ours: whatever runs (or still exits) before this test
    start_standalone!(command, odoo, session, events);
    let dir = TempDir::new().unwrap();
    let file = TsFile::write(dir.path(), "outline.js", OUTLINE);
    file.open(&mut session);
    let _ = &events;
    // our direct children: the shim
    let me = std::process::id();
    let direct: Vec<u32> = lsp_processes_of(&root).into_iter().filter(|pid| !others.contains(pid)).filter(|pid| {
        fs::read_to_string(format!("/proc/{pid}/stat")).ok().and_then(|stat| stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1).and_then(|p| p.parse::<u32>().ok()))) == Some(me)
    }).collect();
    assert!(!direct.is_empty(), "no `--lsp` child of this test process");
    for pid in &direct {
        let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
    std::thread::sleep(Duration::from_millis(300));
    let file_info = session.file_mgr().get_file_info(&file.path).expect("file info");
    let _ = DocumentSymbolFeature::get_symbols(&mut session, file_info); // the bridge finds out TypeScript is gone
    session.sync_odoo.tsserver_bridge = None;
    let left = wait_for_no_lsp_process(&root, &others, Duration::from_secs(2));
    left.iter().for_each(|pid| { let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status(); });
    assert!(left.is_empty(), "processes left after the shim was killed and the bridge dropped: {left:?} (they were killed by this test)");
}

// — follow-ups of the bridge (docs/work/ts7-followups): one round of diagnostics per event, where `tsc` is found, how it stops —

/// A `tsc` that speaks just enough LSP over stdio: it answers `initialize`, `shutdown` and every pulled diagnostic
/// request with one error whose message says which answer it is, and logs every message it receives, one JSON line
/// each, in `received.jsonl` next to it. Its behaviour is the word in the file `mode` next to it:
/// `plain` answers each diagnostic request at once; `reorder` holds the second request of a document after the open
/// (the 2nd of the session) and answers it after the 3rd, which is answered first; `poison` ends the process at a hover
/// of a file whose name has `poison` and answers other hovers with `fine`.
const FAKE_TSC: &str = r#"#!/usr/bin/env python3
import json, os, sys
here = os.path.dirname(os.path.abspath(__file__))
mode = "plain"
if os.path.exists(os.path.join(here, "mode")):
    mode = open(os.path.join(here, "mode")).read().strip()
log = open(os.path.join(here, "received.jsonl"), "a", buffering=1)
stdin = sys.stdin.buffer
stdout = sys.stdout.buffer
def read():
    length = None
    while True:
        line = stdin.readline()
        if not line:
            return None
        line = line.strip()
        if not line:
            break
        key, value = line.split(b":", 1)
        if key.lower() == b"content-length":
            length = int(value)
    return json.loads(stdin.read(length))
def send(message):
    data = json.dumps(message).encode()
    stdout.write(b"Content-Length: %d\r\n\r\n" % len(data) + data)
    stdout.flush()
def answer(request, text):
    error = {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}},
             "severity": 1, "code": 2322, "message": text, "source": "ts"}
    return {"jsonrpc": "2.0", "id": request["id"], "result": {"kind": "full", "items": [error]}}
pulls = 0
held = None
while True:
    message = read()
    if message is None:
        break
    method = message.get("method")
    log.write(json.dumps({"method": method, "id": message.get("id"), "params": message.get("params")}) + "\n")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": message["id"], "result": {"capabilities": {}, "serverInfo": {"name": "fake-tsc", "version": "7.1.0"}}})
    elif method == "textDocument/diagnostic":
        pulls += 1
        if mode == "reorder" and pulls == 2:
            held = message
        elif mode == "reorder" and pulls == 3:
            send(answer(message, "answer to the second request"))
            send(answer(held, "answer to the first request"))
        else:
            send(answer(message, "answer %d" % pulls))
    elif method == "textDocument/hover":
        if mode == "poison" and "poison" in message["params"]["textDocument"]["uri"]:
            os._exit(3)
        send({"jsonrpc": "2.0", "id": message["id"], "result": {"contents": {"kind": "plaintext", "value": "fine"}}})
    elif method == "exit":
        break
    elif method is not None and "id" in message:
        send({"jsonrpc": "2.0", "id": message["id"], "result": None})
"#;

/// Write the fake `tsc` in `dir` with the given mode; its path.
#[cfg(unix)]
fn fake_tsc(dir: &Path, mode: &str) -> String {
    use std::os::unix::fs::PermissionsExt;
    let path = dir.join("fake-tsc");
    fs::write(&path, FAKE_TSC).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(dir.join("mode"), mode).unwrap();
    path.sanitize()
}

/// What the fake `tsc` of `dir` received so far.
fn fake_log(dir: &Path) -> Vec<serde_json::Value> {
    fs::read_to_string(dir.join("received.jsonl")).unwrap_or_default().lines()
        .map(|line| serde_json::from_str(line).expect("a JSON line"))
        .collect()
}

fn pulls_in(log: &[serde_json::Value]) -> Vec<String> {
    log.iter().filter(|m| m["method"] == "textDocument/diagnostic")
        .map(|m| m["params"]["textDocument"]["uri"].as_str().unwrap_or_default().to_string())
        .collect()
}

/// Wait until `enough` holds for the log of the fake `tsc` of `dir`, at most `limit`.
fn wait_for_log(dir: &Path, limit: Duration, enough: impl Fn(&[serde_json::Value]) -> bool) -> Vec<serde_json::Value> {
    let deadline = Instant::now() + limit;
    loop {
        let log = fake_log(dir);
        if enough(&log) || Instant::now() >= deadline {
            return log;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn watched(file: &TsFile, typ: FileChangeType) -> FileEvent {
    FileEvent { uri: file.uri.clone(), typ }
}

#[cfg(unix)]
#[test]
/// T1.1/1.2: one event of the file system with a created, a deleted and a changed script is told to TypeScript once,
/// in the order of the client, and every open file is asked for its diagnostics once, not once per kind of change.
fn test_one_file_system_event_is_one_round_of_diagnostics() {
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let command = fake_tsc(dir.path(), "plain");
    start_standalone!(command, odoo, session, events);
    let work = dir.path().join("work");
    let first = TsFile::write(&work, "first.js", "export const a = 1;\n");
    let second = TsFile::write(&work, "second.js", "export const b = 2;\n");
    let changed = TsFile::write(&work, "changed.js", "export const c = 3;\n");
    let created = TsFile::write(&work, "created.js", "export const d = 4;\n");
    let deleted = TsFile::at(&work.join("deleted.js").sanitize(), "");
    first.open(&mut session);
    second.open(&mut session);
    pump(&mut session, &events, Duration::from_millis(300), |_| false);
    let before = wait_for_log(dir.path(), Duration::from_secs(10), |log| pulls_in(log).len() >= 2);
    assert_eq!(pulls_in(&before).len(), 2, "one pull per opened file at the start");

    // the client's order: changed, created, deleted
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![
        watched(&changed, FileChangeType::CHANGED),
        watched(&created, FileChangeType::CREATED),
        watched(&deleted, FileChangeType::DELETED),
    ] });
    // the rounds are asynchronous: wait for the expected ones, then for any that should not be there
    let _ = wait_for_log(dir.path(), Duration::from_secs(10), |log| pulls_in(log).len() >= 4);
    std::thread::sleep(Duration::from_millis(700));
    let after: Vec<serde_json::Value> = fake_log(dir.path()).into_iter().skip(before.len()).collect();

    let notifications: Vec<&serde_json::Value> = after.iter().filter(|m| m["method"] == "workspace/didChangeWatchedFiles").collect();
    let told: Vec<(String, u64)> = notifications.iter()
        .flat_map(|m| m["params"]["changes"].as_array().cloned().unwrap_or_default())
        .map(|c| (c["uri"].as_str().unwrap_or_default().rsplit('/').next().unwrap_or_default().to_string(), c["type"].as_u64().unwrap_or(0)))
        .collect();
    let mut pulls = pulls_in(&after);
    pulls.sort();
    let mut expected = vec![first.uri.to_string(), second.uri.to_string()];
    expected.sort();
    let mut problems = vec![];
    if notifications.len() != 1 {
        problems.push(format!("one didChangeWatchedFiles for one event, got {}", notifications.len()));
    }
    if told != vec![(S!("changed.js"), 2), (S!("created.js"), 1), (S!("deleted.js"), 3)] {
        problems.push(format!("the changes must be told in the order of the client, each with its type, got {told:?}"));
    }
    if pulls != expected {
        problems.push(format!("one pull of diagnostics for each open file ({} expected), got {}", expected.len(), pulls.len()));
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}

#[cfg(unix)]
#[test]
/// T1.4/1.5: two pulls of the same version of a file, answered in the wrong order (the older one last): the main
/// thread ends with the diagnostics of the newer request.
fn test_a_late_answer_of_an_older_request_does_not_replace_the_newer_one() {
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let command = fake_tsc(dir.path(), "reorder");
    start_standalone!(command, odoo, session, events);
    let work = dir.path().join("work");
    let open = TsFile::write(&work, "open.js", "export const a = 1;\n");
    let other = TsFile::write(&work, "other.js", "export const b = 2;\n");
    open.open(&mut session);
    let _ = wait_for_log(dir.path(), Duration::from_secs(10), |log| !pulls_in(log).is_empty());

    // two events of the file system, so two rounds whatever T1 does inside one event; the first answer is held
    let event = |session: &mut SessionInfo| Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams {
        changes: vec![watched(&other, FileChangeType::CHANGED)],
    });
    event(&mut session);
    let _ = wait_for_log(dir.path(), Duration::from_secs(10), |log| pulls_in(log).len() >= 2);
    event(&mut session);
    let _ = wait_for_log(dir.path(), Duration::from_secs(10), |log| pulls_in(log).len() >= 3);
    let seen = pump(&mut session, &events, Duration::from_secs(3), |_| false);

    let key = session.file_mgr().get_file_info(&open.path).expect("file info of the open file");
    let (_, diagnostics, _) = FileInfo::lsp_diagnostics(&session, key).expect("diagnostics of the open file");
    let messages: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).collect();
    let order: Vec<&str> = seen.iter().filter(|s| s.file == open.path).filter_map(|s| s.items.first()).map(|i| i.message.as_str()).collect();
    assert!(
        messages.iter().any(|m| m.contains("answer to the second request")) && !messages.iter().any(|m| m.contains("answer to the first request")),
        "the main thread must end with the answer to the newer request; it holds {messages:?} (answers reached it in the order {order:?})"
    );
}

#[cfg(unix)]
#[test]
/// A request that ends TypeScript is not sent again to the restarted process (it would end it a second time and spend
/// two of the three restarts); the next request starts TypeScript again and is answered.
fn test_a_request_that_ends_typescript_is_not_sent_again() {
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let command = fake_tsc(dir.path(), "poison");
    start_standalone!(command, odoo, session, events);
    let work = dir.path().join("work");
    let poison = TsFile::write(&work, "poison.js", "export const a = 1;\n");
    let fine = TsFile::write(&work, "fine.js", "export const b = 2;\n");
    poison.open(&mut session);
    fine.open(&mut session);
    let _ = wait_for_log(dir.path(), Duration::from_secs(10), |log| pulls_in(log).len() >= 2);
    let count = |log: &[serde_json::Value], method: &str, name: &str| log.iter()
        .filter(|m| m["method"] == method)
        .filter(|m| name.is_empty() || m["params"]["textDocument"]["uri"].as_str().unwrap_or_default().ends_with(name))
        .count();

    let hover = session.sync_odoo.tsserver_bridge.as_mut().and_then(|bridge| bridge.get_hover(&poison.path, 0, 14));
    assert!(hover.is_none(), "no answer from a TypeScript that died on the request, got {hover:?}");
    let log = fake_log(dir.path());
    assert_eq!(count(&log, "textDocument/hover", "poison.js"), 1, "the request that ended TypeScript was sent again");
    assert_eq!(count(&log, "initialize", ""), 1, "TypeScript was started again for the request that ended it");

    let hover = session.sync_odoo.tsserver_bridge.as_mut().and_then(|bridge| bridge.get_hover(&fine.path, 0, 14));
    let log = fake_log(dir.path());
    assert!(hover.is_some(), "the next request starts TypeScript again and is answered");
    assert_eq!(count(&log, "initialize", ""), 2, "one restart for the next request");
    assert_eq!(count(&log, "textDocument/hover", "poison.js"), 1, "the request that ended TypeScript is not sent after the restart");
}

// — where tsc is found and how it stops —

/// `typescript-<os>-<arch>` of the TypeScript under test, with the native executable in its `lib`.
#[cfg(target_os = "linux")]
fn real_platform_package(command: &str) -> Option<PathBuf> {
    let real = Path::new(command).canonicalize().ok()?; // .../node_modules/typescript/bin/tsc
    let node_modules = real.parent()?.parent()?.parent()?;
    fs::read_dir(node_modules.join("@typescript")).ok()?.flatten().map(|entry| entry.path()).find(|path| path.join("lib/tsc").is_file())
}

/// A platform package at `at` that is the real one: its `lib` is a link to the real `lib`, which holds the native executable.
#[cfg(target_os = "linux")]
fn link_platform_package(real: &Path, at: &Path) {
    fs::create_dir_all(at).unwrap();
    fs::copy(real.join("package.json"), at.join("package.json")).unwrap();
    std::os::unix::fs::symlink(real.join("lib"), at.join("lib")).unwrap();
}

/// A shim that cannot start TypeScript: only the native executable may.
#[cfg(target_os = "linux")]
fn write_failing_shim(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, "#!/bin/sh\necho 'the shim must not start TypeScript: the native executable must' >&2\nexit 3\n").unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// Every package of TypeScript 7 has `lib/getExePath.js`, which is how a package is known to resolve a platform package.
#[cfg(target_os = "linux")]
fn write_get_exe_path(package: &Path) {
    fs::create_dir_all(package.join("lib")).unwrap();
    fs::write(package.join("lib/getExePath.js"), "// stands for the real file: only its presence matters\n").unwrap();
}

const TYPESCRIPT_PACKAGE_JSON: &str = "{\"name\": \"typescript\", \"version\": \"7.1.1\", \"bin\": {\"tsc\": \"./bin/tsc\"}}\n";

/// The npm global layout: `prefix/bin/tsc` links to `prefix/lib/node_modules/typescript/bin/tsc`, and the platform
/// package is inside `typescript`, in its own `node_modules/@typescript`. The command to give.
#[cfg(target_os = "linux")]
fn global_npm_layout(root: &Path, real_platform: &Path) -> String {
    let package = root.join("prefix/lib/node_modules/typescript");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("package.json"), TYPESCRIPT_PACKAGE_JSON).unwrap();
    write_failing_shim(&package.join("bin/tsc"));
    write_get_exe_path(&package);
    link_platform_package(real_platform, &package.join("node_modules/@typescript").join(real_platform.file_name().unwrap()));
    fs::create_dir_all(root.join("prefix/bin")).unwrap();
    std::os::unix::fs::symlink("../lib/node_modules/typescript/bin/tsc", root.join("prefix/bin/tsc")).unwrap();
    root.join("prefix/bin/tsc").sanitize()
}

/// The pnpm layout: `node_modules/.bin/tsc` is a regular file, `node_modules/typescript` links into `.pnpm`, where
/// the platform package is a sibling of the real `typescript`. The command to give.
#[cfg(target_os = "linux")]
fn pnpm_layout(root: &Path, real_platform: &Path) -> String {
    let store = root.join("proj/node_modules/.pnpm/typescript@7.1.1/node_modules");
    fs::create_dir_all(store.join("typescript")).unwrap();
    fs::write(store.join("typescript/package.json"), TYPESCRIPT_PACKAGE_JSON).unwrap();
    write_failing_shim(&store.join("typescript/bin/tsc"));
    write_get_exe_path(&store.join("typescript"));
    link_platform_package(real_platform, &store.join("@typescript").join(real_platform.file_name().unwrap()));
    write_failing_shim(&root.join("proj/node_modules/.bin/tsc"));
    std::os::unix::fs::symlink(".pnpm/typescript@7.1.1/node_modules/typescript", root.join("proj/node_modules/typescript")).unwrap();
    root.join("proj/node_modules/.bin/tsc").sanitize()
}

#[cfg(target_os = "linux")]
fn parent_of(pid: u32) -> Option<u32> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

/// The command starts the native executable itself (no shim, so no process group of its own), and a session on it works.
#[cfg(target_os = "linux")]
fn assert_starts_the_native_executable(command: &str, root: &Path) {
    let root = root.canonicalize().unwrap().to_string_lossy().to_string();
    let (mut child, own_group) = TsServerBridge::cmd_spawn_tsserver(command).expect("the command starts");
    let _ = child.kill();
    let _ = child.wait();
    assert!(!own_group, "{command} was started as a shim (in its own process group), not as the native executable of the package that holds it");

    start_standalone!(command, odoo, session, events);
    let _ = &events;
    // whatever its path on the command line: the tests of this file run one at a time
    let processes = lsp_descendants();
    assert_eq!(processes.len(), 1, "one `--lsp` process of this test, got {processes:?}");
    assert_eq!(parent_of(processes[0]), Some(std::process::id()), "the native executable is our own child, with no shim in between");
    let cmdline = fs::read(format!("/proc/{}/cmdline", processes[0])).unwrap();
    assert!(String::from_utf8_lossy(&cmdline).split('\0').next().is_some_and(|exe| exe.ends_with("/lib/tsc")), "it is the native tsc: {:?}", String::from_utf8_lossy(&cmdline));
    let file = TsFile::write(Path::new(&root), "work/outline.js", OUTLINE);
    file.open(&mut session);
    let file_info = session.file_mgr().get_file_info(&file.path).expect("file info");
    assert!(matches!(DocumentSymbolFeature::get_symbols(&mut session, file_info), Some(DocumentSymbolResponse::Nested(_))), "TypeScript works");
}

#[cfg(target_os = "linux")]
#[test]
/// T2.2: with the global npm layout the platform package is inside `typescript`, in its own `node_modules/@typescript`.
fn test_native_tsc_is_found_in_the_global_npm_layout() {
    let Some(command) = typescript_or_skip("test_native_tsc_is_found_in_the_global_npm_layout") else { return };
    let Some(real) = real_platform_package(&command) else { return eprintln!("skipping: no platform package next to {command}") };
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let command = global_npm_layout(dir.path(), &real);
    assert_starts_the_native_executable(&command, dir.path());
}

#[cfg(target_os = "linux")]
#[test]
/// T2.1: with the pnpm layout `.bin/tsc` is a file and `typescript` links to a directory whose platform package is a
/// sibling: the link is followed before the package is looked for.
fn test_native_tsc_is_found_in_the_pnpm_layout() {
    let Some(command) = typescript_or_skip("test_native_tsc_is_found_in_the_pnpm_layout") else { return };
    let Some(real) = real_platform_package(&command) else { return eprintln!("skipping: no platform package next to {command}") };
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let command = pnpm_layout(dir.path(), &real);
    assert_starts_the_native_executable(&command, dir.path());
}

/// `node` of the real shim of TypeScript is wanted by the tests that run it.
fn node_available() -> bool {
    std::process::Command::new("node").arg("--version").output().is_ok_and(|out| out.status.success())
}

#[cfg(target_os = "linux")]
#[test]
/// T2.3 (and 2.7): the package that is found has no executable: the real shim of TypeScript is started, it says
/// `Executable not found: <path>`, and the error of the start carries the status and that text.
fn test_a_platform_package_without_its_executable_falls_back_to_the_shim_and_says_so() {
    let Some(command) = typescript_or_skip("test_a_platform_package_without_its_executable_falls_back_to_the_shim_and_says_so") else { return };
    let Some(real) = real_platform_package(&command) else { return eprintln!("skipping: no platform package next to {command}") };
    if !node_available() {
        return eprintln!("skipping: no node, the real shim of TypeScript cannot run");
    }
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let package = dir.path().join("prefix/lib/node_modules/typescript");
    fs::create_dir_all(package.parent().unwrap()).unwrap();
    let real_typescript = real.parent().unwrap().parent().unwrap().join("typescript");
    let copied = std::process::Command::new("cp").arg("-r").arg(&real_typescript).arg(&package).status().unwrap();
    assert!(copied.success(), "copy of {real_typescript:?}");
    let platform = package.join("node_modules/@typescript").join(real.file_name().unwrap());
    fs::create_dir_all(&platform).unwrap();
    fs::copy(real.join("package.json"), platform.join("package.json")).unwrap();
    fs::create_dir_all(dir.path().join("prefix/bin")).unwrap();
    std::os::unix::fs::symlink("../lib/node_modules/typescript/bin/tsc", dir.path().join("prefix/bin/tsc")).unwrap();
    let command = dir.path().join("prefix/bin/tsc").sanitize();

    let error = match TsServerBridge::new(&command, crossbeam_channel::unbounded().0, false) {
        Ok(_) => panic!("TypeScript must not start without its executable"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("Executable not found"), "the error says what the shim said: {error}");
    assert!(error.contains("exited") && error.contains("exit status: 1"), "the error carries the status of the process: {error}");
}

#[cfg(unix)]
#[test]
/// T2.7: a `tsc` that dies during the handshake: the error of the start carries its status and its stderr.
fn test_handshake_error_carries_the_status_and_the_stderr() {
    use std::os::unix::fs::PermissionsExt;
    // its `--lsp` process is counted by the tests of the layouts
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("dies");
    fs::write(&path, "#!/bin/sh\necho 'boom: nothing to start here' >&2\nsleep 0.3\nexit 7\n").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    let error = match TsServerBridge::new(&path.sanitize(), crossbeam_channel::unbounded().0, false) {
        Ok(_) => panic!("a process that exits is no TypeScript"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("exit status: 7"), "the status of the process: {error}");
    assert!(error.contains("boom: nothing to start here"), "the stderr of the process: {error}");
}

/// A native `tsc` behind a wrapper that is not in `.bin` and starts it as a child, without `exec`: stopping the
/// wrapper does not stop `tsc`. The command to give and the install root (its processes have it on their command line).
#[cfg(target_os = "linux")]
fn wrapper_around_native(dir: &Path, real_platform: &Path) -> (String, String) {
    use std::os::unix::fs::PermissionsExt;
    let root = dir.canonicalize().unwrap();
    link_platform_package(real_platform, &root.join("native"));
    let wrapper = root.join("wrapper.sh");
    fs::write(&wrapper, format!("#!/bin/sh\n'{}' \"$@\"\ncode=$?\nexit $code\n", root.join("native/lib/tsc").display())).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    (wrapper.sanitize(), root.to_string_lossy().to_string())
}

/// The wrapper (our child) and the native executable (its child) of [`wrapper_around_native`].
#[cfg(target_os = "linux")]
fn wrapper_and_native(root: &str) -> (u32, u32) {
    let processes = lsp_processes_of(root);
    let wrapper = *processes.iter().find(|pid| parent_of(**pid) == Some(std::process::id())).expect("the wrapper is our child");
    let native = *processes.iter().find(|pid| parent_of(**pid) == Some(wrapper)).expect("the native tsc is a child of the wrapper");
    (wrapper, native)
}

#[cfg(target_os = "linux")]
#[test]
/// T3.1: the fallback start through a wrapper (its own process group, `killpg`): the wrapper is killed, `tsc` is left
/// alone until the bridge is dropped; no process of the install is left after the drop.
fn test_no_typescript_process_remains_after_the_wrapper_was_killed() {
    let Some(command) = typescript_or_skip("test_no_typescript_process_remains_after_the_wrapper_was_killed") else { return };
    let Some(real) = real_platform_package(&command) else { return eprintln!("skipping: no platform package next to {command}") };
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let (wrapper_command, root) = wrapper_around_native(dir.path(), &real);
    start_standalone!(wrapper_command, odoo, session, events);
    let _ = &events;
    let (wrapper, native) = wrapper_and_native(&root);
    let _ = std::process::Command::new("kill").args(["-9", &wrapper.to_string()]).status();
    std::thread::sleep(Duration::from_millis(300));
    assert!(fs::metadata(format!("/proc/{native}")).is_ok(), "the native tsc outlives its wrapper (it is in the group that is killed at drop)");
    session.sync_odoo.tsserver_bridge = None;
    let left = wait_for_no_lsp_process(&root, &[], Duration::from_secs(2));
    left.iter().for_each(|pid| { let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status(); });
    assert!(left.is_empty(), "processes left after the wrapper was killed and the bridge dropped: {left:?} (they were killed by this test)");
}

#[cfg(target_os = "linux")]
#[test]
/// T2.4: the wrapper dies during the session. The first request that finds out also stops the native `tsc` that was
/// in its group, at once and not at the drop: minutes later the pid may belong to somebody else. (The same request
/// starts a new TypeScript, which is not looked at here.)
fn test_native_tsc_is_stopped_when_the_first_request_finds_the_wrapper_dead() {
    let Some(command) = typescript_or_skip("test_native_tsc_is_stopped_when_the_first_request_finds_the_wrapper_dead") else { return };
    let Some(real) = real_platform_package(&command) else { return eprintln!("skipping: no platform package next to {command}") };
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    let (wrapper_command, root) = wrapper_around_native(dir.path(), &real);
    start_standalone!(wrapper_command, odoo, session, events);
    let _ = &events;
    let work = TempDir::new().unwrap();
    let file = TsFile::write(work.path(), "outline.js", OUTLINE);
    file.open(&mut session);
    let (wrapper, native) = wrapper_and_native(&root);
    let _ = std::process::Command::new("kill").args(["-9", &wrapper.to_string()]).status();
    std::thread::sleep(Duration::from_millis(300));
    assert!(fs::metadata(format!("/proc/{native}")).is_ok_and(|_| fs::read(format!("/proc/{native}/cmdline")).is_ok_and(|c| !c.is_empty())), "the native tsc is running before the request");

    let hover = session.sync_odoo.tsserver_bridge.as_mut().and_then(|bridge| bridge.get_hover(&file.path, 0, 14));
    let _ = hover; // an answer or not: what matters is what is left
    // (the bridge is still alive here: the drop would kill it too)
    let deadline = Instant::now() + Duration::from_secs(1);
    while lsp_processes_of(&root).contains(&native) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    let still_there = lsp_processes_of(&root).contains(&native);
    if still_there {
        let _ = std::process::Command::new("kill").args(["-9", &native.to_string()]).status();
    }
    assert!(!still_there, "the native tsc {native} still runs after a request found its wrapper dead, with the bridge not yet dropped");
}

// — a template under the jsconfig.json of the user —

const VD_COMPONENT: &str = "import { Component } from \"@odoo/owl\";\nimport { farB } from \"@ts7_vd_b/b\";\nexport class VdComp extends Component {\n    static template = \"ts7_vd_a.VdComp\";\n    value = farB();\n}\n";
const VD_TEMPLATE: &str = "<templates>\n    <t t-name=\"ts7_vd_a.VdComp\">\n        <span t-out=\"this.value\"/>\n    </t>\n</templates>\n";

#[test]
/// T3.2: the virtual document of a template, which sits next to its component under a `jsconfig.json` that includes
/// `**/*.js`, is still in our project: the `@module/...` aliases resolve there and the member keeps its type.
/// (`docs/work/ts7-lsp/review-probes/vdoc.py` showed it for TypeScript alone; this goes through the server.)
fn test_a_template_under_a_foreign_jsconfig_resolves_module_aliases() {
    let Some(command) = typescript_or_skip("test_a_template_under_a_foreign_jsconfig_resolves_module_aliases") else { return };
    let _guard = one_at_a_time();
    let tree = TempDir::new().unwrap();
    fs::write(tree.path().join("jsconfig.json"), "{\"compilerOptions\": {\"allowJs\": true, \"moduleResolution\": \"node\", \"baseUrl\": \".\"}, \"include\": [\"**/*.js\"]}\n").unwrap();
    let addons = tree.path().join("addons");
    write_module(&addons, "ts7_vd_b", "", &[("b.js", "export function farB() {\n    return 1;\n}\n")]);
    write_module(&addons, "ts7_vd_a", "'ts7_vd_b'", &[("a.js", VD_COMPONENT), ("a.xml", VD_TEMPLATE)]);
    let before = snapshot(tree.path());

    let (mut odoo, mut config) = common::setup_server_with_typescript(true, &command);
    config.set_string_list(ConfigKey::AddonsPaths, [
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons").sanitize(),
        addons.sanitize(),
    ]);
    config.set_bool(ConfigKey::TsCheck, true);
    odoo.file_mgr.add_workspace_folder(S!("ts7_vd"), FileMgr::pathname2uri(&addons.sanitize()));
    let (mut session, events) = common::create_init_session_with_typescript(&mut odoo, config);
    assert!(session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start");
    session.sync_odoo.encoding = PositionEncoding::Utf16;
    let _ = &events;

    let js = TsFile::at(&addons.join("ts7_vd_a/static/src/a.js").sanitize(), VD_COMPONENT);
    let xml = TsFile::at(&addons.join("ts7_vd_a/static/src/a.xml").sanitize(), VD_TEMPLATE);
    js.open(&mut session);
    xml.open(&mut session);
    let hover = Odoo::handle_hover(&mut session, HoverParams {
        text_document_position_params: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: xml.uri.clone() },
            position: xml.caret("this.|value"),
        },
        work_done_progress_params: Default::default(),
    }).expect("hover request failed");
    let hover = hover.map(|h| match h.contents {
        HoverContents::Markup(markup) => markup.value,
        other => format!("{other:?}"),
    });
    assert!(hover.as_deref().is_some_and(|text| text.contains("value: number")), "the type of `this.value` in the template comes through the alias of the component: {hover:?}");
    let found = xml.definitions(&mut session, "this.|value");
    let target = js.caret("|value = farB()").line;
    assert!(found.iter().any(|(path, line, _)| *path == js.path && *line == target), "this.value -> {}:{target}, got {found:?}", js.path);
    assert_eq!(snapshot(tree.path()), before, "nothing may be written in the tree of the user");
}

#[cfg(target_os = "linux")]
#[test]
/// L1: a `typescript` of major version 6 (it has no `lib/getExePath.js`, and does not look for a platform package) with
/// a platform package of TypeScript 7 in a `node_modules` above it: the executable of that other package must not be
/// started. The configured command is what runs, and its own failure is the error of the start.
fn test_a_typescript_6_package_does_not_borrow_a_native_executable_from_a_directory_above() {
    let Some(command) = typescript_or_skip("test_a_typescript_6_package_does_not_borrow_a_native_executable_from_a_directory_above") else { return };
    let Some(real) = real_platform_package(&command) else { return eprintln!("skipping: no platform package next to {command}") };
    let _guard = one_at_a_time();
    let dir = TempDir::new().unwrap();
    // the foreign TypeScript 7 platform package, in a node_modules above the project
    link_platform_package(&real, &dir.path().join("node_modules/@typescript").join(real.file_name().unwrap()));
    // the project's own TypeScript 6: a package without getExePath.js, whose shim fails
    let package = dir.path().join("proj/node_modules/typescript");
    fs::create_dir_all(&package).unwrap();
    fs::write(package.join("package.json"), "{\"name\": \"typescript\", \"version\": \"6.0.3\", \"bin\": {\"tsc\": \"./bin/tsc\"}}\n").unwrap();
    write_failing_shim(&package.join("bin/tsc"));
    write_failing_shim(&dir.path().join("proj/node_modules/.bin/tsc"));
    let command = dir.path().join("proj/node_modules/.bin/tsc").sanitize();

    let (mut child, own_group) = TsServerBridge::cmd_spawn_tsserver(&command).expect("the command starts");
    std::thread::sleep(Duration::from_millis(500));
    let exited = child.try_wait().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(
        own_group && exited.is_some_and(|status| status.code() == Some(3)),
        "the command itself (the shim, which exits with 3) must be started, not an executable of another package: own group {own_group}, exit {exited:?}"
    );
    let error = match TsServerBridge::new(&command, crossbeam_channel::unbounded().0, false) {
        Ok(_) => panic!("a TypeScript 6 package must not start the TypeScript 7 executable found above it"),
        Err(error) => error.to_string(),
    };
    assert!(error.contains("the shim must not start TypeScript"), "the failure of the configured command is reported: {error}");
}
