use lsp_types::{CompletionList, FileChangeType, CompletionTriggerKind, DiagnosticSeverity, DocumentSymbol, Location, Position, Range};
use serde_json::{Value, json};
use crate::features::tsserver_completion::{TsCompletionDetails, is_auto_import, is_valid_completion_entry, response_to_completion_details, ts_item_to_completion_item};
use crate::utils::{HashMap, HashSet, PathSanitizer};
use tracing::{debug, info, warn};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::constants::DiagnosticSource;
use crate::core::file_mgr::FileMgr;
use crate::features::semantic_tokens::SemanticTokensFeature;
use crate::threads::{ThreadMessage, TsServerDiagnostics};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(10);
/// TypeScript can take a while to boot on a cold start (Windows especially, where
/// antivirus scanning is common), so the initial handshake gets a much longer budget
/// than a regular request/response round-trip.
const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);
/// Number of trailing stderr lines kept around to enrich a startup failure message.
const STDERR_HISTORY_LEN: usize = 20;
/// How long `Drop` lets TypeScript answer `shutdown` and leave after `exit` before killing it.
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);
/// The id of the `initialize` request.
const INITIALIZE_ID: u64 = 1;
/// The name TypeScript is told to look for in the ancestors of a file (`customConfigFileName`): a virtual
/// document of that name at the root of the file system is the config of every file.
const CONFIG_FILE_NAME: &str = "odoo-ls.tsconfig.json";

/**
 * TsServerBridge is a bridge between the LSP server and TypeScript 7, which it drives as an LSP server
 * (`tsc --lsp --stdio`). It manages the process, sends requests to it, and receives responses from it.
 * All requests are blocking for the answer; a reader thread routes the responses, and answers the requests
 * TypeScript sends to its client (`workspace/configuration`, `client/registerCapability`, ...).
 *
 * LSP has no external projects. The project is a `tsconfig` sent as a virtual JSON document at the root of the
 * file system ([`CONFIG_FILE_NAME`]), listing all root files and the `paths` registered for the project
 * ("@odoo/owl" for ex). TypeScript is told (`workspace/configuration`, `customConfigFileName`) to look for that
 * name in the ancestors of a file before any `tsconfig.json` / `jsconfig.json`, so a config the user keeps above
 * the files does not take them away; the virtual document is an ancestor of every file and nothing is written
 * on disk. Roots change by a full-text `didChange` of that document: the next request already sees them.
 * Only open files are injected into TypeScript. All other files are only parsed by oxc.
 */
pub struct TsServerBridge {
    child: Child,
    /// Shared with the reader thread, which answers the requests of TypeScript.
    writer: Arc<Mutex<ChildStdin>>,
    /// Pending responses (`result` or `error` members of the message) keyed by id, filled by the reader thread.
    responses: Arc<Mutex<HashMap<u64, Value>>>,
    /// Notified by the reader thread every time a new response is inserted.
    response_notify: Arc<Condvar>,
    next_id: u64,
    /// Whether the child is the leader of its own process group (a Node shim that starts the native `tsc`):
    /// the whole group is killed with it. Cleared once the group has been killed (see [`Self::child_exited`]).
    own_group: bool,
    /// Last version given to a document: versions are unique over the whole bridge, so that the answer to a
    /// pull of a document opened before can never match the version of the document opened again.
    last_version: i32,
    /// Files the client has open, listed in `files` of the project.
    /// Dropped on close.
    /// Disjoint from [`Self::transient_roots`].
    /// May overlap [`Self::permanent_roots`]; the payload dedups.
    opened_files: HashSet<String>,
    /// Evictable roots: reference-expansion files (never opened — read from disk) and the
    /// OWL virtual docs. Dropped as a block once they outgrow the retention budget.
    transient_roots: HashSet<String>,
    /// The subset of [`Self::transient_roots`] we sent a `didOpen` for, and must therefore close
    /// on eviction (see [`Self::evict_transient_roots`]).
    open_virtual_docs: HashSet<String>,
    /// Whether the project roots changed since the last send of the config document.
    staged_roots_dirty: bool,
    /// entries that map import identifiers to lookup locations (`paths` in the project
    /// config), e.g. "@odoo/owl" as key and resolved paths matching it.
    /// see [`super::tsserver_paths::generate_paths_map`]
    project_paths: HashMap<String, Vec<String>>,
    /// Files needed to resolve types (ambient declarations in `.d.ts`) and find
    /// import candidates, accumulated per opened module.
    /// Permanent: never opened, never evicted.
    permanent_roots: HashSet<String>,
    /// The props docs of open files (`this.props` from `static props`, see
    /// [`crate::features::owl_props`]): open file -> (doc path, content sent). `None` until the
    /// file first types a component; a root, like its file, from then until the file is closed.
    props_docs: HashMap<String, (String, Option<String>)>,
    /// The documents TypeScript holds open (`didOpen` sent, `didClose` not yet) and their last version.
    doc_versions: HashMap<String, i32>,
    /// Names of the modules ambient `.d.ts` roots declare (`declare module "name"`), the bare specifiers
    /// TypeScript may offer in an auto-import that need no alias.
    ambient_modules: HashSet<String>,
    project_open: bool,
    ts_check: bool,
    /// The open files under `// @ts-check`: they report the types given to others (see `owl_props`).
    ts_check_files: HashSet<String>,
    version: Option<String>,
    /// The legend the server answers semantic tokens in, as the indices of ours: for each of its token types
    /// the index in our legend, for each of its modifiers the bit in ours (`None`: we have no such name).
    /// TypeScript 7.0 answers in the legend of the client, 7.1 in its own.
    semantic_map: Option<SemanticMap>,
    /// Shared with the reader thread: where the answers to pull diagnostics are routed.
    diagnostics: Arc<DiagnosticRouting>,
    /// The documents opened for the client's open files ([`Self::open_file`], which asks for their diagnostics at once),
    /// the only ones that are closed with `didClose`. TypeScript 7.1.1-rc panics ("tried to delete a non-existent entry",
    /// `configFileRegistryBuilder.didCloseFile`) at the `didClose` of a document that was opened in the same batch as another
    /// one and was not the target of a request in it: ours (props, virtual and the like) are emptied instead, see [`Self::close_doc`].
    closable: HashSet<String>,
    /// The text of each open document, to send them again to a TypeScript that was started again
    texts: HashMap<String, String>,
    /// What a restart needs: the command, and where to tell the user that TypeScript was given up
    command: String,
    sender: crossbeam_channel::Sender<ThreadMessage>,
    /// When the process died, the last five minutes
    deaths: Vec<Instant>,
    /// The last request was written and its answer did not come (see `request`)
    request_was_pending: bool,
    /// TypeScript died too often: no more restarts
    given_up: bool,
}

/// How the answers to `textDocument/diagnostic` reach the main thread without anybody waiting for them:
/// a request is registered in `pending` (id -> file, version asked), the reader thread takes the answer
/// off the pending requests, drops it when the document moved on (`versions`), splits it into the three
/// sources and sends them to the main thread.
struct DiagnosticRouting {
    sender_to_main: crossbeam_channel::Sender<ThreadMessage>,
    pending: Mutex<HashMap<u64, (String, i32)>>,
    /// The last version sent to TypeScript of each open document; absent once closed.
    versions: Mutex<HashMap<String, i32>>,
    /// The id of the latest pull of each open document, recorded before the request is written: TypeScript does
    /// not answer in order, only the latest pull may publish.
    latest_pulls: Mutex<HashMap<String, u64>>,
}


/// Token types and modifiers of the legend of the server, as the indices of ours (see `semantic_map`).
type SemanticMap = (Vec<Option<u32>>, Vec<Option<u32>>);

/// A goto/references result: `(file_path, start_line, start_char, end_line,
/// end_char)`, 0-based (LSP convention). The raw form of an LSP [`Location`];
/// [`ts_to_lsp_location`] converts one into a `Location`.
pub type TsLocation = (String, u32, u32, u32, u32);

/// 0-based line, column in UTF-16 units.
pub struct Utf16Position { pub line: u32, pub character: u32 }

pub struct TsDiagnostic {
    pub range: std::ops::Range<Utf16Position>,
    pub severity: DiagnosticSeverity,
    pub code: String,
    pub message: String,
}

/// The two goto requests taking a position and answering with locations.
#[derive(Debug, Clone, Copy)]
enum GotoCommand {
    Definition,
    TypeDefinition,
}

impl GotoCommand {
    fn method(self) -> &'static str {
        match self {
            GotoCommand::Definition => "textDocument/definition",
            GotoCommand::TypeDefinition => "textDocument/typeDefinition",
        }
    }
}

impl std::fmt::Debug for TsServerBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TsServerBridge")
            .field("next_id", &self.next_id)
            .finish_non_exhaustive()
    }
}

/// The byte offset of a position (UTF-16 columns) in `text`, at the end of the text or of the line when it is past it
fn offset_of(text: &str, line: u32, character: u32) -> usize {
    let mut start = 0;
    for _ in 0..line {
        match text[start..].find('\n') {
            Some(at) => start += at + 1,
            None => return text.len(),
        }
    }
    let mut units = 0;
    for (at, ch) in text[start..].char_indices() {
        if ch == '\n' || units >= character {
            return start + at;
        }
        units += ch.len_utf16() as u32;
    }
    text.len()
}

/// The edit of `didChange` made on the copy of the text that a restart sends again
fn apply_edit(text: &mut String, start: (u32, u32), end: (u32, u32), new_text: &str) {
    let (from, to) = (offset_of(text, start.0, start.1), offset_of(text, end.0, end.1));
    if from <= to {
        text.replace_range(from..to, new_text);
    }
}

fn uri_of(path: &str) -> String {
    FileMgr::pathname2uri(path).to_string()
}

/// Whether TypeScript reads the file at `path`: a script (`.js`, `.ts`, `.mjs`, `.cjs` and their variants, `.d.ts`)
/// or the config of a project.
fn is_typescript_file(path: &str) -> bool {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    matches!(name, "tsconfig.json" | "jsconfig.json")
        || name.ends_with(".json") && (name.starts_with("tsconfig.") || name.starts_with("jsconfig."))
        || [".js", ".jsx", ".ts", ".tsx", ".mjs", ".cjs", ".mts", ".cts"].iter().any(|ext| name.ends_with(ext))
}

/// The workspace root told to TypeScript.
fn root_uri() -> String {
    if cfg!(windows) { uri_of(&std::env::temp_dir().sanitize()) } else { "file:///".to_string() }
}

/// Whether the process `pid` no longer exists (`false` where this cannot be told).
fn process_is_gone(pid: u32) -> bool {
    #[cfg(unix)]
    {
        matches!(nix::sys::signal::kill(nix::unistd::Pid::from_raw(pid as i32), None), Err(nix::errno::Errno::ESRCH))
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        false
    }
}

/// The `languageId` TypeScript expects for the file at `path`.
fn language_id(path: &str) -> &'static str {
    match Path::new(path).extension().and_then(|e| e.to_str()) {
        Some("ts" | "mts" | "cts") => "typescript",
        Some("tsx") => "typescriptreact",
        Some("jsx") => "javascriptreact",
        _ => "javascript",
    }
}

fn position_params(file_path: &str, line: u32, character: u32) -> Value {
    json!({
        "textDocument": { "uri": uri_of(file_path) },
        "position": { "line": line, "character": character },
    })
}

impl TsServerBridge {

    /// The file `command` names (a path, or a name looked up in `PATH`, with the Windows shim extensions).
    fn resolve_command(command: &str) -> Option<PathBuf> {
        if command.contains('/') || command.contains('\\') {
            return Some(PathBuf::from(command));
        }
        let extensions: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
        std::env::split_paths(&std::env::var_os("PATH")?)
            .flat_map(|dir| extensions.iter().map(move |ext| dir.join(format!("{command}{ext}"))))
            .find(|candidate| candidate.is_file())
    }

    /// The native `tsc` of TypeScript 7 behind the shim `command` (`node_modules/.bin/tsc`, a Node script that
    /// starts the native executable of the platform package, as `lib/getExePath.js` of TypeScript does).
    /// Starting it directly leaves no shim between us and the process: stopping the one stops TypeScript.
    /// `None` when `command` is not such a shim (or the platform package is missing): it is then started as is.
    fn native_tsc(command: &str) -> Option<PathBuf> {
        let resolved = Self::resolve_command(command)?.canonicalize().ok()?;
        let bin_dir = resolved.parent()?;
        let package = if bin_dir.file_name()? == "bin" && bin_dir.parent()?.file_name()? == "typescript" {
            bin_dir.parent()?.to_path_buf()
        } else if bin_dir.file_name()? == ".bin" {
            bin_dir.parent()?.join("typescript").canonicalize().ok()?
        } else {
            return None;
        };
        let manifest: Value = serde_json::from_slice(&std::fs::read(package.join("package.json")).ok()?).ok()?;
        if manifest.get("name").and_then(Value::as_str) != Some("typescript") {
            return None;
        }
        // only TypeScript 7 resolves a platform package (`lib/getExePath.js`); another one runs as the command says
        if !package.join("lib").join("getExePath.js").is_file() {
            return None;
        }
        let platform = match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            os => os,
        };
        let arch = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            "x86" => "ia32",
            arch => arch,
        };
        // as `lib/getExePath.js`: the first platform package found in the package itself or in a directory above
        let name = format!("typescript-{platform}-{arch}");
        let platform_package = package.ancestors().map(|dir| dir.join("node_modules").join("@typescript").join(&name)).find(|dir| dir.is_dir())?;
        let exe = platform_package.join("lib").join(if cfg!(windows) { "tsc.exe" } else { "tsc" });
        exe.is_file().then_some(exe)
    }

    /// Start `tsc --lsp --stdio`; whether the child leads its own process group (see `own_group`).
    pub fn cmd_spawn_tsserver(tsserver_path: &str) -> std::io::Result<(Child, bool)> {
        let piped = |command: &mut Command| command
            .args(["--lsp", "--stdio"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn();
        if let Some(native) = Self::native_tsc(tsserver_path) {
            debug!("TypeScript: starting the native executable {:?}", native);
            return piped(&mut Command::new(native)).map(|child| (child, false));
        }
        #[cfg(target_os = "windows")]
        {
            // tsc is usually installed as a `.cmd`/`.bat` shim on Windows, which
            // isn't directly executable; route it through cmd.exe like a shell would.
            Command::new("cmd")
                .args(["/c", tsserver_path, "--lsp", "--stdio"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map(|child| (child, false))
        }
        #[cfg(not(target_os = "windows"))]
        {
            use std::os::unix::process::CommandExt;
            // a shim that starts the real process: its own group, killed as a whole
            piped(Command::new(tsserver_path).process_group(0)).map(|child| (child, true))
        }
    }

    /// Drain the child's stderr in the background so its pipe buffer never fills
    /// up and blocks the process. Everything is logged as it arrives, and the
    /// last few lines are kept around so a startup failure can be reported with
    /// the actual error text instead of a guess.
    fn spawn_stderr_drain(child: &mut Child) -> Arc<Mutex<Vec<String>>> {
        let history = Arc::new(Mutex::new(Vec::new()));
        let Some(stderr) = child.stderr.take() else {
            return history;
        };
        let history_thread = Arc::clone(&history);
        thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                let trimmed = line.trim_end().to_string();
                warn!("typescript stderr: {}", trimmed);
                let mut history = history_thread.lock().unwrap();
                history.push(trimmed);
                if history.len() > STDERR_HISTORY_LEN {
                    history.remove(0);
                }
                line.clear();
            }
        });
        history
    }

    /// Remove the project directories (`<pid>-<n>`) that older versions of the bridge left in the cache of
    /// processes that no longer exist (killed, crashed). Nothing is created there any more.
    fn remove_dead_project_dirs() {
        let Some(base) = crate::utils::odoo_ls_cache_dir("ts-projects") else { return };
        let Ok(entries) = std::fs::read_dir(&base) else { return };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some((pid, counter)) = name.to_str().and_then(|name| name.split_once('-')) else { continue };
            let (Ok(pid), Ok(_)) = (pid.parse::<u32>(), counter.parse::<u64>()) else { continue };
            if !process_is_gone(pid) {
                continue;
            }
            debug!("TypeScript: removing the project directory {:?} of the dead process {}", entry.path(), pid);
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }

    pub fn new(tsserver_path: &str, sender_to_main: crossbeam_channel::Sender<ThreadMessage>, ts_check: bool) -> std::io::Result<Self> {
        // The `tsserver` of TypeScript 6 neither speaks LSP, answers, nor exits: do not wait for it.
        let file_name = Path::new(tsserver_path).file_name().and_then(|name| name.to_str()).unwrap_or_default().to_ascii_lowercase();
        if matches!(file_name.as_str(), "tsserver" | "tsserver.cmd" | "tsserver.exe") {
            return Err(std::io::Error::other(format!(
                "\"{tsserver_path}\" is a tsserver: OdooLS needs the tsc of TypeScript 7.1 or later (run as `tsc --lsp --stdio`)"
            )));
        }
        Self::remove_dead_project_dirs();
        let (mut child, own_group) = TsServerBridge::cmd_spawn_tsserver(tsserver_path)?;
        info!("TypeScript process started (pid {:?})", child.id());

        let stderr_history = TsServerBridge::spawn_stderr_drain(&mut child);

        let responses = Arc::new(Mutex::new(HashMap::default()));
        let response_notify = Arc::new(Condvar::new());
        let restart_sender = sender_to_main.clone();
        let diagnostics = Arc::new(DiagnosticRouting {
            sender_to_main,
            pending: Mutex::new(HashMap::default()),
            versions: Mutex::new(HashMap::default()),
            latest_pulls: Mutex::new(HashMap::default()),
        });
        let writer = match TsServerBridge::start_reader_thread(&mut child, Arc::clone(&responses), Arc::clone(&response_notify), Arc::clone(&diagnostics)) {
            Ok(writer) => writer,
            Err(err) => {
                Self::kill_child(&mut child, own_group);
                return Err(err);
            }
        };

        let mut bridge = Self {
            child,
            writer,
            responses,
            response_notify,
            next_id: INITIALIZE_ID + 1,
            own_group,
            last_version: 0,
            opened_files: HashSet::default(),
            transient_roots: HashSet::default(),
            open_virtual_docs: HashSet::default(),
            staged_roots_dirty: false,
            project_paths: HashMap::default(),
            permanent_roots: HashSet::default(),
            ambient_modules: HashSet::default(),
            project_open: false,
            props_docs: HashMap::default(),
            doc_versions: HashMap::default(),
            ts_check,
            ts_check_files: HashSet::default(),
            version: None,
            semantic_map: None,
            diagnostics,
            closable: HashSet::default(),
            texts: HashMap::default(),
            command: tsserver_path.to_string(),
            sender: restart_sender,
            deaths: vec![],
            request_was_pending: false,
            given_up: false,
        };

        // On error, `bridge` is dropped: the process is killed.
        bridge.handshake(tsserver_path, &stderr_history)?;
        Ok(bridge)
    }

    /// Kill `child` (with its process group, if it leads one) and wait for it.
    fn kill_child(child: &mut Child, own_group: bool) {
        #[cfg(unix)]
        if own_group {
            let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(child.id() as i32), nix::sys::signal::Signal::SIGKILL);
        }
        #[cfg(not(unix))]
        let _ = own_group;
        let _ = child.kill();
        let _ = child.wait();
    }

    /// `try_wait` of the child. When the child has exited on its own and led its own group, the group (the
    /// native `tsc` behind the shim) is killed at once and no longer signalled: the pid may be reused later.
    fn child_exited(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        let status = self.child.try_wait()?;
        if status.is_some() && self.own_group {
            #[cfg(unix)]
            let _ = nix::sys::signal::killpg(nix::unistd::Pid::from_raw(self.child.id() as i32), nix::sys::signal::Signal::SIGKILL);
            self.own_group = false;
        }
        Ok(status)
    }

    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    pub fn minor_version(&self) -> Option<u32> {
        self.version.as_deref()?.split('.').nth(1)?.parse().ok()
    }

    pub fn major_version(&self) -> Option<u32> {
        self.version.as_deref()?.split('.').next()?.parse().ok()
    }

    /// What this client declares to TypeScript: what the bridge uses, and nothing more. Semantic tokens come
    /// back in the legend of the server (`SemanticTokensFeature::legend`), TypeScript having none of its own.
    fn client_capabilities() -> Value {
        let legend = SemanticTokensFeature::legend();
        json!({
            "general": { "positionEncodings": ["utf-16"] },
            "workspace": {
                "configuration": true,
                "workspaceFolders": true,
                "didChangeWatchedFiles": { "dynamicRegistration": true },
            },
            "textDocument": {
                "synchronization": { "dynamicRegistration": false },
                "completion": {
                    "contextSupport": true,
                    "completionItem": {
                        "snippetSupport": false,
                        "labelDetailsSupport": true,
                        "documentationFormat": ["markdown", "plaintext"],
                        "resolveSupport": { "properties": ["detail", "documentation", "additionalTextEdits"] },
                    },
                },
                "hover": { "contentFormat": ["markdown", "plaintext"] },
                "definition": { "linkSupport": false },
                "typeDefinition": { "linkSupport": false },
                "references": {},
                "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
                // no `publishDiagnostics`: TypeScript then waits to be asked
                "diagnostic": { "dynamicRegistration": false, "relatedDocumentSupport": false },
                "semanticTokens": {
                    "requests": { "full": true },
                    "tokenTypes": legend.token_types,
                    "tokenModifiers": legend.token_modifiers,
                    "formats": ["relative"],
                },
            },
        })
    }

    /// Confirm TypeScript actually speaks LSP by performing a real round-trip (`initialize`) instead of
    /// guessing from timing or stderr output. A slow-starting server is waited for (up to
    /// `STARTUP_TIMEOUT`); a command that fails immediately (e.g. `cmd.exe` reporting "not recognized", the
    /// `tsc` of TypeScript 6 refusing `--lsp`) is reported at once; one that runs but never speaks LSP (the
    /// `tsserver` of TypeScript 6) is given up on when the timeout is over.
    fn handshake(&mut self, tsserver_path: &str, stderr_history: &Mutex<Vec<String>>) -> std::io::Result<()> {
        // TypeScript finds the project of a file by the config ancestors of the file (see `CONFIG_FILE_NAME`), not by
        // the workspace: the root of the file system is as good as any, and it holds nothing of ours.
        let project_uri = root_uri();
        self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": INITIALIZE_ID,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "clientInfo": { "name": "odoo-ls" },
                "rootUri": project_uri,
                "workspaceFolders": [{ "uri": project_uri, "name": "odoo-ls-project" }],
                "capabilities": Self::client_capabilities(),
            },
        }))?;
        let deadline = Instant::now() + STARTUP_TIMEOUT;

        loop {
            if let Some(status) = self.child_exited()? {
                let message = stderr_history.lock().unwrap().join("\n");
                return Err(std::io::Error::other(format!(
                    "process exited immediately ({status}) while trying to run \"{tsserver_path}\"{}",
                    if message.is_empty() { String::new() } else { format!(": {message}") }
                )));
            }

            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(std::io::Error::other(format!(
                    "TypeScript did not respond to the initial handshake within {:?}; check that \"{tsserver_path}\" is the tsc of TypeScript 7",
                    STARTUP_TIMEOUT
                )));
            }

            let guard = self.responses.lock().unwrap();
            if guard.contains_key(&INITIALIZE_ID) {
                break;
            }
            // Wait in short increments rather than for the full remaining
            // duration so we keep polling for an early process exit above.
            let poll_timeout = remaining.min(Duration::from_millis(100));
            drop(self.response_notify.wait_timeout(guard, poll_timeout).unwrap());
        }

        let response = self.responses.lock().unwrap().remove(&INITIALIZE_ID)
            .ok_or_else(|| std::io::Error::other("TypeScript handshake response vanished unexpectedly"))?;
        match response.get("result") {
            Some(result) if result.get("capabilities").is_some() => {
                let version = result.get("serverInfo").and_then(|info| info.get("version")).and_then(Value::as_str);
                info!("TypeScript handshake succeeded (version {})", version.unwrap_or("unknown"));
                self.version = version.map(str::to_string);
                self.semantic_map = result.pointer("/capabilities/semanticTokensProvider/legend").map(semantic_map_of);
                self.notify("initialized", json!({}))?;
                Ok(())
            }
            _ => Err(std::io::Error::other(format!("TypeScript rejected the initial handshake: {response}"))),
        }
    }

    /// The reader thread: routes the responses to whoever waits for them, answers the requests of TypeScript
    /// (it may stall waiting for the answer to `workspace/configuration` or `client/registerCapability`),
    /// and ignores its notifications. Returns the shared writer.
    fn start_reader_thread(
        child: &mut Child,
        responses: Arc<Mutex<HashMap<u64, Value>>>,
        response_notify: Arc<Condvar>,
        diagnostics: Arc<DiagnosticRouting>,
    ) -> std::io::Result<Arc<Mutex<ChildStdin>>> {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("Unable to get TypeScript stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("Unable to get TypeScript stdout"))?;
        let writer = Arc::new(Mutex::new(stdin));
        let writer_thread = Arc::clone(&writer);

        thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut last_warn_at: Option<Instant> = None;
            loop {
                match read_message_from(&mut reader) {
                    Ok(msg) => {
                        last_warn_at = None;
                        handle_message(&writer_thread, &responses, &response_notify, &diagnostics, msg)
                    }
                    Err(e) => {
                        if e.kind() == std::io::ErrorKind::UnexpectedEof {
                            warn!("TypeScript reader thread stopped: {}", e);
                            break;
                        }
                        let now = Instant::now();
                        if last_warn_at.is_none_or(|last| now.duration_since(last) >= Duration::from_secs(5)) {
                            warn!("TypeScript reader thread error: {}", e);
                            last_warn_at = Some(now);
                        }
                    }
                }
            }
            // wake the waiters up: nothing will come
            response_notify.notify_all();
        });
        Ok(writer)
    }

    /// The config documents: the paths of the virtual `odoo-ls.tsconfig.json` at the root of the file system. A
    /// root has a different file system root on each drive of Windows, so one document per drive that holds a root.
    fn config_doc_paths(&self) -> Vec<String> {
        #[cfg(windows)]
        {
            let mut drives: Vec<String> = self.root_files().into_iter().filter_map(|path| path.get(..2)).filter(|d| d.ends_with(':')).map(|d| d.to_string()).collect();
            drives.sort();
            drives.dedup();
            if !drives.is_empty() {
                return drives.into_iter().map(|drive| format!("{drive}/{CONFIG_FILE_NAME}")).collect();
            }
        }
        vec![format!("/{CONFIG_FILE_NAME}")]
    }

    /// Sorted, because the payload — and hence the program construction — must be reproducible; deduped because
    /// the permanent sets may name a path the client also has open.
    fn root_files(&self) -> Vec<&str> {
        let mut names: Vec<&String> = self.opened_files
            .iter()
            .chain(self.transient_roots.iter())
            .chain(self.permanent_roots.iter())
            .chain(self.props_docs.values().filter(|(_, sent)| sent.is_some()).map(|(path, _)| path))
            .collect();
        names.sort();
        names.dedup();
        names.into_iter().map(String::as_str).collect()
    }

    /// The text of the config document at `config_path`: paths are absolute (the document is not next to anything).
    fn project_config(&self, config_path: &str) -> String {
        let drive = config_path.get(..2).filter(|drive| drive.ends_with(':'));
        let files: Vec<&str> = self.root_files().into_iter().filter(|file| drive.is_none_or(|drive| file.starts_with(drive))).collect();
        let paths_value: serde_json::Map<String, Value> = self.project_paths
            .iter()
            .map(|(k, v)| (k.clone(), json!(v)))
            .collect();
        json!({
            "compilerOptions": {
                "allowJs": true,
                "checkJs": self.ts_check,
                "noEmit": true,
                // TypeScript 7 removed `moduleResolution: node` and `baseUrl`
                "module": "esnext",
                "moduleResolution": "bundler",
                "paths": paths_value,
                // Empty and present are both load-bearing: do not fill it, do not drop it.
                // Why: `core::js_module_scope`.
                "typeRoots": [],
                "disableSizeLimit": true,
            },
            "files": files,
            // no file is found by pattern: only the listed ones belong to the project
            "include": [],
        }).to_string()
    }

    /// Send the config documents with the current root set: `didOpen` the first time, a full-text `didChange`
    /// after. The next request already sees the roots. Clears the dirty flag of the roots.
    fn update_project(&mut self) {
        self.staged_roots_dirty = false;
        for path in self.config_doc_paths() {
            let text = self.project_config(&path);
            self.sync_doc(&path, &text, "json");
        }
    }

    /// The next version of a document, unique over the bridge.
    fn next_version(&mut self) -> i32 {
        self.last_version += 1;
        self.last_version
    }

    /// Send the content of a document: `didOpen` the first time, a full-text `didChange` after.
    fn sync_doc(&mut self, file_path: &str, content: &str, language_id: &str) {
        let uri = uri_of(file_path);
        let version = self.next_version();
        self.texts.insert(file_path.to_string(), content.to_string());
        self.diagnostics.versions.lock().unwrap().insert(file_path.to_string(), version);
        let _ = if self.doc_versions.insert(file_path.to_string(), version).is_some() {
            self.notify("textDocument/didChange", json!({
                "textDocument": { "uri": uri, "version": version },
                "contentChanges": [{ "text": content }],
            }))
        } else {
            self.notify("textDocument/didOpen", json!({
                "textDocument": { "uri": uri, "languageId": language_id, "version": version, "text": content },
            }))
        };
    }

    pub fn open_file(&mut self, file_path: &str, file_content: &str) {
        if self.opened_files.insert(file_path.to_string()) {
            // A reference expansion may already have staged this path; it is pinned now, so
            // drop it there rather than list it twice in the project.
            self.transient_roots.remove(file_path);
            if self.project_open {
                // The file joins the project before it is opened, so it is opened in it.
                self.update_project();
            }
        }
        // a document that no earlier one of ours opened: its diagnostics are asked for next, so it can be closed
        if !self.doc_versions.contains_key(file_path) {
            self.closable.insert(file_path.to_string());
        }
        self.sync_doc(file_path, file_content, language_id(file_path));
        self.pull_diagnostics(file_path);
    }

    /// Ask for the diagnostics of an open real file (never a virtual or props doc) without waiting: the
    /// reader thread forwards the answer to the main thread, see [`DiagnosticRouting`].
    fn pull_diagnostics(&mut self, file_path: &str) {
        let Some(&version) = self.doc_versions.get(file_path) else { return };
        let id = self.next_id;
        self.next_id += 1;
        self.diagnostics.pending.lock().unwrap().insert(id, (file_path.to_string(), version));
        self.diagnostics.latest_pulls.lock().unwrap().insert(file_path.to_string(), id);
        let sent = self.write_message(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "textDocument/diagnostic",
            "params": { "textDocument": { "uri": uri_of(file_path) } },
        }));
        if sent.is_err() {
            self.diagnostics.pending.lock().unwrap().remove(&id);
        }
    }

    /// Send a virtual doc's content and register it as a transient root, **without**
    /// rewriting the project — call [`Self::commit_staged_roots`] once the batch is
    /// staged. Diagnostics are never asked for (a virtual doc must never publish diagnostics);
    /// script kind JS (checkJs expando inference is JS-only); re-staging an open path refreshes its content.
    ///
    /// Content is sent *before* the doc becomes a root on purpose: the file does not exist on disk,
    /// so the first request against a new path must find it open
    /// (see `server/docs/owl-virtual-docs.md` §7).
    pub fn stage_virtual_doc(&mut self, file_path: &str, content: &str) {
        self.stage_doc_of_kind(file_path, content, "JS");
    }

    fn stage_doc_of_kind(&mut self, file_path: &str, content: &str, script_kind: &str) {
        let language_id = if script_kind == "TS" { "typescript" } else { "javascript" };
        self.sync_doc(file_path, content, language_id);
        if self.open_virtual_docs.insert(file_path.to_string()) {
            self.transient_roots.insert(file_path.to_string());
            self.staged_roots_dirty = true;
        }
    }

    /// Whether TypeScript type-checks JS (`checkJs`, the `ts_check` setting).
    pub fn ts_check(&self) -> bool {
        self.ts_check
    }

    /// Send the props doc of the open file `js_path` (at `doc_path`), `content` `None` when the file
    /// types no component (see [`crate::features::owl_props`]). Staged only, as
    /// [`Self::stage_virtual_doc`] (content first, see there), but a root until the file is
    /// closed: a doc sent once is emptied, not closed, when the file stops typing a component.
    /// Re-sent only when its content changes. Tracking the file (even with `None`) is what
    /// [`Self::has_props_doc`] answers.
    pub fn set_props_doc(&mut self, js_path: &str, doc_path: &str, content: Option<&str>) {
        let (doc_path, sent) = self.props_docs.entry(js_path.to_string())
            .or_insert_with(|| (doc_path.to_string(), None))
            .clone();
        let Some(content) = content.or(sent.as_ref().map(|_| "export {};\n")) else { return };
        if sent.as_deref() == Some(content) {
            return;
        }
        self.sync_doc(&doc_path, content, "typescript");
        if sent.is_none() {
            // A copy staged for a template's virtual doc is the file's now: no eviction closes it.
            self.open_virtual_docs.remove(&doc_path);
            self.transient_roots.remove(&doc_path);
            self.staged_roots_dirty = true;
        }
        if let Some(entry) = self.props_docs.get_mut(js_path) {
            entry.1 = Some(content.to_string());
        }
    }
    /// Whether a file under `// @ts-check` is open.
    pub fn has_ts_check_files(&self) -> bool {
        !self.ts_check_files.is_empty()
    }

    /// Whether the open file `js_path` is under `// @ts-check`. Gives the open files whose props docs are to be sent
    /// again, when the answer of [`Self::has_ts_check_files`] changes.
    pub fn set_ts_check(&mut self, js_path: &str, is_checked: bool) -> Vec<String> {
        let before = self.has_ts_check_files();
        if is_checked {
            self.ts_check_files.insert(js_path.to_string());
        } else {
            self.ts_check_files.remove(js_path);
        }
        if !before && self.has_ts_check_files() {
            // the docs staged behind the templates too
            let staged: Vec<String> = self.open_virtual_docs.iter().filter(|path| path.ends_with(crate::features::owl_props::PROPS_DTS_SUFFIX)).cloned().collect();
            for path in staged {
                self.stage_doc_of_kind(&path, "export {};\n", "TS");
            }
        }
        if before == self.has_ts_check_files() { vec![] } else { self.props_docs.keys().cloned().collect() }
    }

    /// Whether the open file `js_path` has a props doc, see [`Self::set_props_doc`].
    pub fn has_props_doc(&self, js_path: &str) -> bool {
        self.props_docs.contains_key(js_path)
    }

    /// Stage the props doc of a component file behind a template's virtual doc: transient, as
    /// the virtual doc. Not when the file is open: its own props doc is the one sent.
    pub fn stage_props_doc(&mut self, doc_path: &str, content: &str) {
        if self.props_docs.values().any(|(path, sent)| path == doc_path && sent.is_some()) {
            return;
        }
        self.stage_doc_of_kind(doc_path, content, "TS");
    }

    /// How many transient roots are currently registered — expansion roots plus open virtual docs.
    /// The caller uses this to decide when the accumulated set has outgrown its budget.
    pub fn transient_root_count(&self) -> usize {
        self.transient_roots.len()
    }

    /// Register files as project roots **without opening them** (TypeScript reads them from
    /// disk — no diagnostics for files the user never opened), so a subsequent `references`
    /// request finds the callers living in them. Staged only, see
    /// [`Self::commit_staged_roots`].
    pub fn stage_transient_roots(&mut self, paths: &[String]) {
        for path in paths {
            // A path another set already carries needs no retention budget spent on it.
            if !self.opened_files.contains(path) && !self.permanent_roots.contains(path) {
                self.staged_roots_dirty |= self.transient_roots.insert(path.clone());
            }
        }
    }

    /// Drop every transient root, closing the open virtual docs among them (an *open* file
    /// stays in the program of TypeScript, so dropping it from the config alone frees nothing).
    /// Staged only: evict-then-restage still pays a single project rebuild.
    pub fn evict_transient_roots(&mut self) {
        for path in std::mem::take(&mut self.open_virtual_docs) {
            self.close_file(&path);
        }
        self.staged_roots_dirty |= !self.transient_roots.is_empty();
        self.transient_roots.clear();
    }

    /// One send of the config document covering everything staged since the last commit; a no-op
    /// when nothing changed (every re-send makes TypeScript rebuild the program — the
    /// reason staging exists). Before the project exists the staged roots stay pending; the
    /// first `open_external_project` sends the union anyway.
    pub fn commit_staged_roots(&mut self) {
        if self.staged_roots_dirty && self.project_open {
            self.update_project();
        }
    }


    /// Open the project of this instance: `paths` map import patterns like `"@web/*"` to filesystem globs
    /// (written in the config document, which makes TypeScript load the project for the files that follow).
    pub fn open_external_project(&mut self, paths: HashMap<String, Vec<String>>) {
        self.project_paths = paths;
        self.update_project();
        self.project_open = true;
    }

    /// Used to register:
    ///   - ambient-declaration `.d.ts` roots an opened file needs
    ///   - JS files an opened file's module may import
    /// 
    /// Additive over every module opened so far, never subtracted.
    /// [`crate::core::js_module_scope`] explains why they are roots and why the union only grows.
    /// Stages only, flushed by [`Self::commit_staged_roots`].
    pub fn stage_permanent_roots(&mut self, paths: &[String]) {
        for path in paths {
            if self.permanent_roots.insert(path.clone()) {
                self.staged_roots_dirty = true;
                if path.ends_with(".d.ts") && let Ok(text) = std::fs::read_to_string(path) {
                    self.ambient_modules.extend(ambient_module_names(&text));
                }
            }
        }
    }

    /// Returns a list of `(file_path, start_line, start_char, end_line, end_char)` tuples
    /// for the definition of the symbol at the given position.
    pub fn get_definition(
        &mut self,
        file_path: &str,
        line: u32,
        character: u32,
    ) -> Vec<TsLocation> {
        self.goto_targets(GotoCommand::Definition, file_path, line, character)
    }

    /// Same, but for the declaration of the *type* of the symbol at the given position.
    pub fn get_type_definition(
        &mut self,
        file_path: &str,
        line: u32,
        character: u32,
    ) -> Vec<TsLocation> {
        self.goto_targets(GotoCommand::TypeDefinition, file_path, line, character)
    }

    /// `definition` and `typeDefinition` share a request and a response shape.
    fn goto_targets(
        &mut self,
        command: GotoCommand,
        file_path: &str,
        line: u32,
        character: u32,
    ) -> Vec<TsLocation> {
        let result = self.request(command.method(), position_params(file_path, line, character));
        result.as_ref().map(locations_of).unwrap_or_default()
    }

    /// Returns a list of `(file_path, start_line, start_char, end_line, end_char)` tuples
    /// for all references to the symbol at the given position.
    pub fn get_references(
        &mut self,
        file_path: &str,
        line: u32,
        character: u32,
    ) -> Vec<TsLocation> {
        let mut params = position_params(file_path, line, character);
        params["context"] = json!({ "includeDeclaration": true });
        let result = self.request("textDocument/references", params);
        result.as_ref().map(locations_of).unwrap_or_default()
    }

    /// Apply an incremental edit to an already-opened file.
    /// All positions are 0-based (LSP convention), as TypeScript wants them.
    pub fn change_file(
        &mut self,
        file_path: &str,
        start_line: u32,
        start_char: u32,
        end_line: u32,
        end_char: u32,
        new_text: &str,
    ) {
        if !self.doc_versions.contains_key(file_path) {
            debug!("TypeScript: change of a file that is not open: {}", file_path);
            return;
        }
        let version = self.next_version();
        self.doc_versions.insert(file_path.to_string(), version);
        if let Some(text) = self.texts.get_mut(file_path) {
            apply_edit(text, (start_line, start_char), (end_line, end_char), new_text);
        }
        self.diagnostics.versions.lock().unwrap().insert(file_path.to_string(), version);
        let _ = self.notify("textDocument/didChange", json!({
            "textDocument": { "uri": uri_of(file_path), "version": version },
            "contentChanges": [{
                "range": {
                    "start": { "line": start_line, "character": start_char },
                    "end": { "line": end_line, "character": end_char },
                },
                "text": new_text,
            }],
        }));
        self.pull_diagnostics(file_path);
    }

    /// Un-pin a file the client closed. Bounds the roots, which would otherwise grow for the
    /// whole session, and costs no references: every query re-derives its roots and re-stages
    /// what is missing (see [`Self::stage_transient_roots`]).
    ///
    /// No rewrite of the project — a whole-program rebuild on every closed tab is not worth it.
    /// Until the next one, the file stays listed as a root but is read from disk (that is what
    /// closing means), so the root set is a stale *superset*: nothing is ever missing from it.
    pub fn close_file(&mut self, file_path: &str) {
        self.close_doc(file_path);
        self.opened_files.remove(file_path);
        // Its props doc goes with it, as the file: no rebuild.
        if let Some((doc_path, Some(_))) = self.props_docs.remove(file_path) {
            self.close_doc(&doc_path);
        }
    }

    /// Close a document. Only the documents of the client's open files are closed with `didClose` (see [`Self::closable`]);
    /// any other is emptied and stays open (the file that is closed by the client is read from the disk again, a document of
    /// ours holds nothing): TypeScript crashes at the close of one that was never the target of a request.
    fn close_doc(&mut self, file_path: &str) {
        if !self.doc_versions.contains_key(file_path) {
            return;
        }
        if !self.closable.remove(file_path) {
            let text = if self.opened_files.contains(file_path) { std::fs::read_to_string(file_path).unwrap_or_default() } else { String::from("export {};\n") };
            self.sync_doc(file_path, &text, language_id(file_path));
            return;
        }
        self.doc_versions.remove(file_path);
        self.texts.remove(file_path);
        self.diagnostics.versions.lock().unwrap().remove(file_path);
        self.diagnostics.latest_pulls.lock().unwrap().remove(file_path);
        let _ = self.notify("textDocument/didClose", json!({ "textDocument": { "uri": uri_of(file_path) } }));
    }

    /// Tell TypeScript that files changed on disk, as the `workspace/didChangeWatchedFiles` of a client does:
    /// TypeScript does not watch the file system itself, so a closed root changed by a `git checkout` or another
    /// editor would stay as it was read. Only what TypeScript reads is sent (scripts and the configs of
    /// projects), each as `(path, kind)`; the open documents are not on disk for TypeScript, and are skipped. The open
    /// files are then asked for their diagnostics again.
    pub fn files_changed(&mut self, changes: &[(String, FileChangeType)]) {
        let changes: Vec<Value> = changes.iter()
            .filter(|(path, _)| is_typescript_file(path) && !self.doc_versions.contains_key(path))
            .map(|(path, kind)| json!({
                "uri": uri_of(path),
                "type": if *kind == FileChangeType::CREATED { 1 } else if *kind == FileChangeType::DELETED { 3 } else { 2 },
            }))
            .collect();
        if !changes.is_empty() {
            let _ = self.notify("workspace/didChangeWatchedFiles", json!({ "changes": changes }));
            // The diagnostics are pulled, nobody pushes them: ask again for every open file, one of them may
            // import what changed.
            let mut open: Vec<String> = self.opened_files.iter().filter(|path| self.doc_versions.contains_key(*path)).cloned().collect();
            open.sort();
            for path in open {
                self.pull_diagnostics(&path);
            }
        }
    }

    /// Returns markdown hover text for the given position, or `None` if TypeScript
    /// has no information at that location.
    pub fn get_hover(&mut self, file_path: &str, line: u32, character: u32) -> Option<String> {
        let result = self.request("textDocument/hover", position_params(file_path, line, character))?;
        let contents = result.get("contents")?;
        let text = match contents {
            Value::String(text) => text.clone(),
            Value::Array(parts) => parts.iter().filter_map(marked_string_text).collect::<Vec<_>>().join("\n\n"),
            other => marked_string_text(other)?,
        };
        (!text.trim().is_empty()).then_some(text)
    }

    /// Completions at a position, as our items: every one carries the resolve data of ours
    /// ([`TsCompletionResolveData`]) so `completionItem/resolve` can fetch its signature and docs — and,
    /// for auto-imports, the import edit. Import-statement completions come with their own edit.
    ///
    /// Auto-imports are dropped when `include_auto_imports` is false (a template expression cannot carry an
    /// import) and when they are outside `module_scope`, see [`is_valid_completion_entry`].
    pub fn completion_list_for_content(
        &mut self,
        file_path: &str,
        line: u32,
        character: u32,
        trigger_kind: CompletionTriggerKind,
        include_auto_imports: bool,
        module_scope: Option<&[String]>,
    ) -> CompletionList {
        let mut params = position_params(file_path, line, character);
        params["context"] = json!({ "triggerKind": trigger_kind });
        let Some(result) = self.request("textDocument/completion", params) else {
            return CompletionList::default();
        };
        let (is_incomplete, entries) = match &result {
            Value::Array(entries) => (false, entries.as_slice()),
            list => (
                list.get("isIncomplete").and_then(Value::as_bool).unwrap_or(false),
                list.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default(),
            ),
        };
        CompletionList {
            is_incomplete,
            items: entries
                .iter()
                .filter(|entry| if is_auto_import(entry) {
                    include_auto_imports && is_valid_completion_entry(entry, file_path, &self.project_paths, &self.ambient_modules, module_scope)
                } else {
                    true
                })
                .filter_map(|entry| ts_item_to_completion_item(entry, file_path, line, character))
                .collect(),
        }
    }

    /// Second half of any completion: the entry's signature and docs, plus — for auto-imports
    /// — the import edit, through `completionItem/resolve`. TypeScript finds the entry again from its own `data`
    /// (handed back as it made it); edits touching other files are dropped (LSP's `additionalTextEdits`
    /// cannot express them).
    pub fn completion_entry_details(
        &mut self,
        _file_path: &str,
        _line: u32,
        _character: u32,
        name: &str,
        _source: Option<&str>,
        data: Option<&Value>,
    ) -> Option<TsCompletionDetails> {
        let mut item = json!({ "label": name });
        if let Some(data) = data {
            item["data"] = data.clone();
        }
        let result = self.request("completionItem/resolve", item)?;
        response_to_completion_details(&result)
    }

    /// Returns the document symbol tree for a JS/TS file. TypeScript answers a tree (`DocumentSymbol[]`, asked
    /// for in the capabilities); a flat `SymbolInformation[]` is accepted too, and kept flat.
    pub fn get_nav_tree(&mut self, file_path: &str) -> Vec<DocumentSymbol> {
        let params = json!({ "textDocument": { "uri": uri_of(file_path) } });
        let Some(Value::Array(items)) = self.request("textDocument/documentSymbol", params) else {
            return vec![];
        };
        items.iter().filter_map(document_symbol_of).collect()
    }

    /// Whole-file semantic tokens, as `(start, length, token_type, modifiers)` tuples, `start`/`length`
    /// being UTF-16 code-unit offsets into the file, in ascending order. The types and modifiers are those of
    /// our legend (see `semantic_map`); the relative positions of LSP are made absolute with the line starts of
    /// `text`, the current content of the document (the bridge keeps no copy: ranged edits would leave it stale).
    pub fn get_semantic_tokens(&mut self, file_path: &str, text: &str) -> Vec<(u32, u32, u32, u32)> {
        let params = json!({ "textDocument": { "uri": uri_of(file_path) } });
        let Some(result) = self.request("textDocument/semanticTokens/full", params) else {
            return vec![];
        };
        let line_starts = utf16_line_starts(text);
        let Some(data) = result.get("data").and_then(Value::as_array) else {
            return vec![];
        };
        let tokens = decode_semantic_tokens(data, &line_starts);
        let Some((types, modifiers)) = &self.semantic_map else {
            return tokens;
        };
        tokens.into_iter().filter_map(|(start, length, token_type, bits)| {
            let token_type = (*types.get(token_type as usize)?)?;
            let bits = (0..32).filter(|bit| bits & (1 << bit) != 0)
                .filter_map(|bit| modifiers.get(bit).copied().flatten())
                .fold(0, |acc, ours| acc | (1 << ours));
            Some((start, length, token_type, bits))
        }).collect()
    }

    /// Send a request and wait for its result: `None` on an error answer, on the timeout, or when
    /// the process is gone.
    fn request(&mut self, method: &str, params: Value) -> Option<Value> {
        if !self.ensure_alive() {
            return None;
        }
        let answer = self.request_once(method, params.clone());
        // a request that was written and whose answer was pending when TypeScript died may be the one that killed it: it is
        // not sent again (it would spend a second death of the three); the next request starts the process
        if answer.is_none() && !self.request_was_pending && !matches!(self.child_exited(), Ok(None)) && self.restart() {
            return self.request_once(method, params);
        }
        answer
    }

    /// Whether the process runs; if it is gone, it is started again (see [`Self::restart`])
    fn ensure_alive(&mut self) -> bool {
        !self.given_up && (matches!(self.child_exited(), Ok(None)) || self.restart())
    }

    /// TypeScript died: start it again with the project and the open documents, once for each death. After three deaths
    /// in five minutes it is given up, and the user is told once.
    fn restart(&mut self) -> bool {
        let now = Instant::now();
        self.deaths.retain(|at| now.duration_since(*at) < Duration::from_secs(300));
        self.deaths.push(now);
        let own_group = self.own_group;
        Self::kill_child(&mut self.child, own_group);
        if self.deaths.len() >= 3 {
            return self.give_up("TypeScript stopped three times in five minutes");
        }
        warn!("TypeScript: the process is gone, starting it again");
        let (mut child, own_group) = match Self::cmd_spawn_tsserver(&self.command) {
            Ok(started) => started,
            Err(err) => return self.give_up(&format!("TypeScript cannot be started again: {err}")),
        };
        let stderr_history = Self::spawn_stderr_drain(&mut child);
        let responses = Arc::new(Mutex::new(HashMap::default()));
        let response_notify = Arc::new(Condvar::new());
        let writer = match Self::start_reader_thread(&mut child, Arc::clone(&responses), Arc::clone(&response_notify), Arc::clone(&self.diagnostics)) {
            Ok(writer) => writer,
            Err(err) => {
                Self::kill_child(&mut child, own_group);
                return self.give_up(&format!("TypeScript cannot be started again: {err}"));
            }
        };
        self.child = child;
        self.own_group = own_group;
        self.writer = writer;
        self.responses = responses;
        self.response_notify = response_notify;
        self.next_id = INITIALIZE_ID + 1;
        self.diagnostics.pending.lock().unwrap().clear();
        self.diagnostics.versions.lock().unwrap().clear();
        self.diagnostics.latest_pulls.lock().unwrap().clear();
        let command = self.command.clone();
        if let Err(err) = self.handshake(&command, &stderr_history) {
            let own_group = self.own_group;
            Self::kill_child(&mut self.child, own_group);
            return self.give_up(&format!("TypeScript cannot be started again: {err}"));
        }
        // the project first, then the documents that were open, as they were
        let texts = std::mem::take(&mut self.texts);
        self.doc_versions.clear();
        if self.project_open {
            self.update_project();
        }
        let config = self.config_doc_paths();
        let mut documents: Vec<(String, String)> = texts.into_iter().filter(|(path, _)| !config.contains(path)).collect();
        documents.sort();
        // ours first, then each file of the client with a request of its own, as `open_file` does: one that is opened in a
        // batch with others and not asked for in it cannot be closed (see `closable`)
        let (open, ours): (Vec<_>, Vec<_>) = documents.into_iter().partition(|(path, _)| self.opened_files.contains(path));
        for (path, text) in ours {
            self.sync_doc(&path, &text, language_id(&path));
        }
        for (path, text) in open {
            self.sync_doc(&path, &text, language_id(&path));
            self.pull_diagnostics(&path);
        }
        true
    }

    fn give_up(&mut self, reason: &str) -> bool {
        warn!("{reason}: the JavaScript features that need it are off until the server is restarted");
        self.given_up = true;
        let _ = self.sender.send(ThreadMessage::TsServerStopped(format!("{reason}: the JavaScript features that need TypeScript are off until the server is restarted")));
        false
    }

    /// One try of [`Self::request`]
    fn request_once(&mut self, method: &str, params: Value) -> Option<Value> {
        let id = self.next_id;
        self.next_id += 1;
        debug!("Sent to TypeScript: request {} (id {})", method, id);
        self.request_was_pending = false;
        self.write_message(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).ok()?;
        self.request_was_pending = true;
        let response = self.read_response_for_request(id)?;
        self.request_was_pending = false;
        if let Some(error) = response.get("error") {
            debug!("TypeScript answered {} with an error: {}", method, error);
            return None;
        }
        response.get("result").filter(|result| !result.is_null()).cloned()
    }

    fn notify(&mut self, method: &str, params: Value) -> std::io::Result<()> {
        debug!("Sent to TypeScript: notification {}", method);
        self.write_message(&json!({ "jsonrpc": "2.0", "method": method, "params": params }))
    }

    fn write_message(&mut self, payload: &Value) -> std::io::Result<()> {
        write_to(&self.writer, payload)
    }

    fn read_response_for_request(&mut self, id: u64) -> Option<Value> {
        let deadline = Instant::now() + RESPONSE_TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                warn!("TypeScript: timeout waiting for response to request {}", id);
                return None;
            }
            let exited = matches!(self.child_exited(), Ok(Some(_)));
            let guard = self.responses.lock().unwrap();
            // Check before waiting to avoid missing a notification that already fired.
            if guard.contains_key(&id) {
                let mut guard = guard;
                return guard.remove(&id);
            }
            if exited {
                warn!("TypeScript: the process is gone, request {} will not be answered", id);
                return None;
            }
            let (mut guard, wait_result) = self.response_notify.wait_timeout(guard, remaining.min(Duration::from_millis(200))).unwrap();
            if let Some(response) = guard.remove(&id) {
                return Some(response);
            }
            let _ = wait_result;
            // Spurious wake-up or poll tick — loop and try again.
        }
    }
}

impl DiagnosticRouting {
    /// Forward the answer to a pull of `file` at `version` to the main thread: three messages, one per source,
    /// each sent even when empty so that a fixed error disappears. An answer for a version that is not the
    /// last of the document or that of a pull superseded by a later one, or an error answer, is dropped.
    fn deliver(&self, file: String, version: i32, id: u64, response: &Value) {
        if self.versions.lock().unwrap().get(&file) != Some(&version)
            || self.latest_pulls.lock().unwrap().get(&file) != Some(&id)
        {
            debug!("TypeScript: stale diagnostics of {} (version {}) dropped", file, version);
            return;
        }
        let Some(result) = response.get("result") else {
            debug!("TypeScript answered the diagnostics of {} with an error: {:?}", file, response.get("error"));
            return;
        };
        // `unchanged` cannot happen: no `previousResultId` is ever sent
        let items = result.get("items").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let mut syntax = vec![];
        let mut semantic = vec![];
        let mut suggestion = vec![];
        for item in items {
            let Some((source, diagnostic)) = lsp_diagnostic_to_ts(item) else { continue };
            match source {
                DiagnosticSource::JS_TSSERVER_SYNTAX => syntax.push(diagnostic),
                DiagnosticSource::JS_TSSERVER_SUGGESTION => suggestion.push(diagnostic),
                _ => semantic.push(diagnostic),
            }
        }
        for (diagnostic_level, diagnostics) in [
            (DiagnosticSource::JS_TSSERVER_SYNTAX, syntax),
            (DiagnosticSource::JS_TSSERVER_SEMANTIC, semantic),
            (DiagnosticSource::JS_TSSERVER_SUGGESTION, suggestion),
        ] {
            let _ = self.sender_to_main.send(ThreadMessage::TsServerDiagnostics(TsServerDiagnostics {
                file: file.clone(),
                diagnostic_level,
                diagnostics,
            }));
        }
    }
}

/// An LSP diagnostic of TypeScript as a [`TsDiagnostic`], with the source it is published under: hints are
/// suggestions, TS1xxx codes are syntax errors, the rest is semantic. Positions are 0-based UTF-16 already.
fn lsp_diagnostic_to_ts(item: &Value) -> Option<(DiagnosticSource, TsDiagnostic)> {
    let message = item.get("message").and_then(Value::as_str)?;
    let position = |value: Option<&Value>| -> Option<Utf16Position> {
        Some(Utf16Position {
            line: value?.get("line")?.as_u64()? as u32,
            character: value?.get("character")?.as_u64()? as u32,
        })
    };
    let range = item.get("range")?;
    let number = match item.get("code") {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(s)) => s.parse().ok(),
        _ => None,
    };
    let severity = match item.get("severity").and_then(Value::as_u64) {
        Some(1) | None => DiagnosticSeverity::ERROR,
        Some(2) => DiagnosticSeverity::WARNING,
        Some(3) => DiagnosticSeverity::INFORMATION,
        Some(_) => DiagnosticSeverity::HINT,
    };
    let source = if severity == DiagnosticSeverity::HINT {
        DiagnosticSource::JS_TSSERVER_SUGGESTION
    } else if number.is_some_and(|code| (1000..2000).contains(&code)) {
        DiagnosticSource::JS_TSSERVER_SYNTAX
    } else {
        DiagnosticSource::JS_TSSERVER_SEMANTIC
    };
    Some((source, TsDiagnostic {
        range: position(range.get("start"))?..position(range.get("end"))?,
        severity,
        code: number.map_or_else(|| "tsserver".to_string(), |code| format!("tsserver_{code}")),
        message: message.to_string(),
    }))
}

/// The positions in our legend of the names of the legend of the server, see [`TsServerBridge::semantic_map`].
fn semantic_map_of(server: &Value) -> SemanticMap {
    let ours = SemanticTokensFeature::legend();
    let names = |key: &str| server.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
    let map = |key: &str, ours: Vec<&str>| names(key).iter()
        .map(|name| name.as_str().and_then(|name| ours.iter().position(|o| *o == name)).map(|i| i as u32))
        .collect();
    (
        map("tokenTypes", ours.token_types.iter().map(|t| t.as_str()).collect()),
        map("tokenModifiers", ours.token_modifiers.iter().map(|t| t.as_str()).collect()),
    )
}

/// The names in the `declare module "name"` (or `'name'`) of `text`, ambient modules a bare specifier can name.
fn ambient_module_names(text: &str) -> Vec<String> {
    let mut names = vec![];
    for (at, _) in text.match_indices("declare module") {
        let rest = text[at + "declare module".len()..].trim_start();
        let Some(quote) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') else { continue };
        if let Some(end) = rest[1..].find(quote) {
            names.push(rest[1..1 + end].to_string());
        }
    }
    names
}

/// The UTF-16 offset of the start of each line of `text` (lines end with `\n`, `\r\n` or `\r`, as in LSP).
fn utf16_line_starts(text: &str) -> Vec<u32> {
    let mut starts = vec![0];
    let mut offset = 0u32;
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        offset += c.len_utf16() as u32;
        if c == '\r' && chars.peek() == Some(&'\n') {
            chars.next();
            offset += 1;
        }
        if c == '\n' || c == '\r' {
            starts.push(offset);
        }
    }
    starts
}

/// Decode the relative `data` of `SemanticTokens` into `(start, length, type, modifiers)`, `start` being
/// an UTF-16 offset in the file. A token on a line the document does not have is dropped.
fn decode_semantic_tokens(data: &[Value], line_starts: &[u32]) -> Vec<(u32, u32, u32, u32)> {
    let (mut line, mut character) = (0u32, 0u32);
    data.as_chunks::<5>().0.iter()
        .filter_map(|token| {
            let n = |i: usize| token[i].as_u64().map(|v| v as u32);
            let (delta_line, delta_start) = (n(0)?, n(1)?);
            if delta_line == 0 {
                character += delta_start;
            } else {
                line += delta_line;
                character = delta_start;
            }
            let start = line_starts.get(line as usize)? + character;
            Some((start, n(2)?, n(3)?, n(4)?))
        })
        .collect()
}

/// A `DocumentSymbol` (tree) or a `SymbolInformation` (flat) of TypeScript, as a `DocumentSymbol`; symbols
/// without a name or the `<global>` one are dropped, as with TypeScript 6.
fn document_symbol_of(item: &Value) -> Option<DocumentSymbol> {
    let mut symbol = if item.get("location").is_some() {
        let info = serde_json::from_value::<lsp_types::SymbolInformation>(item.clone()).ok()?;
        #[allow(deprecated)]
        DocumentSymbol {
            name: info.name,
            detail: info.container_name,
            kind: info.kind,
            tags: info.tags,
            deprecated: None,
            range: info.location.range,
            selection_range: info.location.range,
            children: None,
        }
    } else {
        serde_json::from_value::<DocumentSymbol>(item.clone()).ok()?
    };
    if symbol.name.is_empty() || symbol.name == "<global>" {
        return None;
    }
    // the selection range must be inside the range
    let (r, s) = (symbol.range, symbol.selection_range);
    if !((r.start.line, r.start.character) <= (s.start.line, s.start.character) && (s.end.line, s.end.character) <= (r.end.line, r.end.character)) {
        symbol.selection_range = r;
    }
    if let Some(children) = item.get("children").and_then(Value::as_array) {
        symbol.children = Some(children.iter().filter_map(document_symbol_of).collect());
    }
    Some(symbol)
}

fn write_to(writer: &Mutex<ChildStdin>, payload: &Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(payload)?;
    let mut stdin = writer.lock().unwrap();
    stdin.write_all(format!("Content-Length: {}\r\n\r\n", body.len()).as_bytes())?;
    stdin.write_all(&body)?;
    stdin.flush()
}

/// The settings TypeScript 7 reads from the sections `typescript` and `javascript` (the keys of
/// `UserPreferences` of its sources): the import-statement completions (`import { useSpea|`) are off unless
/// asked for, `suggest.autoImports` makes the exports of other modules part of the list, and
/// `customConfigFileName` is the name of the config TypeScript looks for first in the ancestors of a file
/// ([`CONFIG_FILE_NAME`]).
fn language_settings() -> Value {
    json!({
        "suggest": {
            "includeCompletionsForImportStatements": true,
            "autoImports": true,
        },
        "customConfigFileName": CONFIG_FILE_NAME,
    })
}

/// The answer to a request of TypeScript: `workspace/configuration` gets [`language_settings`] for the sections
/// `typescript` and `javascript` (`customConfigFileName` alone for `js/ts`), and `null` for the others
/// (TypeScript then keeps its defaults), everything else (`client/registerCapability`,
/// `window/workDoneProgress/create`, ...) gets `null`.
fn answer_to_server_request(method: &str, params: Option<&Value>) -> Value {
    if method == "workspace/configuration" {
        let items = params.and_then(|p| p.get("items")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        return Value::Array(items.iter().map(|item| match item.get("section").and_then(Value::as_str) {
            Some("typescript" | "javascript") => language_settings(),
            Some("js/ts") => json!({ "customConfigFileName": CONFIG_FILE_NAME }),
            _ => Value::Null,
        }).collect());
    }
    Value::Null
}

fn handle_message(
    writer: &Mutex<ChildStdin>,
    responses: &Mutex<HashMap<u64, Value>>,
    response_notify: &Condvar,
    diagnostics: &DiagnosticRouting,
    msg: Value,
) {
    let method = msg.get("method").and_then(Value::as_str);
    match (method, msg.get("id")) {
        (Some(method), Some(id)) => {
            let result = answer_to_server_request(method, msg.get("params"));
            debug!("TypeScript request {} answered", method);
            if let Err(err) = write_to(writer, &json!({ "jsonrpc": "2.0", "id": id, "result": result })) {
                warn!("Unable to answer TypeScript's {}: {}", method, err);
            }
        }
        (Some(method), None) => debug!("TypeScript notification ignored: {}", method),
        (None, Some(id)) => {
            if let Some(id) = id.as_u64() {
                let pull = diagnostics.pending.lock().unwrap().remove(&id);
                if let Some((file, version)) = pull {
                    diagnostics.deliver(file, version, id, &msg);
                    return;
                }
                responses.lock().unwrap().insert(id, msg);
                response_notify.notify_all();
            } else {
                debug!("TypeScript: response with an id that is not ours: {}", msg);
            }
        }
        (None, None) => debug!("TypeScript: unexpected message: {}", msg),
    }
}

/// The text of a hover `MarkedString` or `MarkupContent`.
fn marked_string_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(map) => {
            let text = map.get("value").and_then(Value::as_str)?;
            Some(match map.get("language").and_then(Value::as_str) {
                Some(language) => format!("```{language}\n{text}\n```"),
                None => text.to_string(),
            })
        }
        _ => None,
    }
}

/// The locations of a `Location | Location[] | LocationLink[]` result.
fn locations_of(result: &Value) -> Vec<TsLocation> {
    let one = |entry: &Value| -> Option<TsLocation> {
        let uri = entry.get("uri").or_else(|| entry.get("targetUri")).and_then(Value::as_str)?;
        let range = entry.get("range").or_else(|| entry.get("targetSelectionRange"))?;
        let number = |value: Option<&Value>| value.and_then(Value::as_u64).map(|n| n as u32);
        let (start, end) = (range.get("start")?, range.get("end")?);
        Some((
            FileMgr::uri2pathname(uri),
            number(start.get("line"))?,
            number(start.get("character"))?,
            number(end.get("line"))?,
            number(end.get("character"))?,
        ))
    };
    match result {
        Value::Array(entries) => entries.iter().filter_map(one).collect(),
        entry => one(entry).into_iter().collect(),
    }
}

fn read_message_from(stdout: &mut BufReader<ChildStdout>) -> std::io::Result<Value> {
    let mut content_length: usize = 0;
    loop {
        let mut header_line = String::new();
        stdout.read_line(&mut header_line)?;
        if header_line.is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "TypeScript closed stdout",
            ));
        }
        let trimmed = header_line.trim_end();
        if trimmed.is_empty() {
            if content_length > 0 {
                break;
            }
            // Skip blank lines that appear before the first header (e.g. injected
            // by cmd.exe or left over as a trailing newline after the previous body).
            continue;
        }
        if let Some((name, value)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }

    let mut body = vec![0_u8; content_length];
    stdout.read_exact(&mut body)?;

    let value: Value = serde_json::from_slice(&body)?;
    Ok(value)
}

impl Drop for TsServerBridge {
    fn drop(&mut self) {
        if self.child_exited().ok().flatten().is_none() {
            let id = self.next_id;
            self.next_id += 1;
            if self.write_message(&json!({ "jsonrpc": "2.0", "id": id, "method": "shutdown" })).is_ok() {
                let deadline = Instant::now() + SHUTDOWN_GRACE;
                while Instant::now() < deadline && !self.responses.lock().unwrap().contains_key(&id) {
                    thread::sleep(Duration::from_millis(10));
                }
                let _ = self.notify("exit", Value::Null);
                let deadline = Instant::now() + SHUTDOWN_GRACE;
                while Instant::now() < deadline && matches!(self.child_exited(), Ok(None)) {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
        let own_group = self.own_group;
        Self::kill_child(&mut self.child, own_group);
    }
}

/// A raw tsserver [`TsLocation`] as an LSP `Location`, positions passed through verbatim
/// (tsserver reports UTF-16 — the same assumption the whole JS result path makes).
pub fn ts_to_lsp_location(loc: &TsLocation) -> Location {
    let (file, sl, sc, el, ec) = loc;
    Location {
        uri: FileMgr::pathname2uri(file),
        range: Range {
            start: Position { line: *sl, character: *sc },
            end: Position { line: *el, character: *ec },
        },
    }
}
