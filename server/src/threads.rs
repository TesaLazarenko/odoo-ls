use std::{collections::VecDeque, path::{Path, PathBuf}, sync::{Arc, Mutex}, time::Instant};

use crossbeam_channel::{Receiver, Sender, TryRecvError};
use lsp_server::{ErrorCode, Message, RequestId, Response, ResponseError};
use lsp_types::{CompletionItem, CompletionResponse, DocumentSymbolResponse, GotoDefinitionResponse, Hover, Location, LogMessageParams, MessageType, SemanticTokensResult, ShowMessageParams, WorkspaceSymbol, WorkspaceSymbolResponse, notification::{DidChangeConfiguration, DidChangeTextDocument, DidChangeWatchedFiles, DidChangeWorkspaceFolders,
    DidCloseTextDocument, DidCreateFiles, DidDeleteFiles, DidOpenTextDocument, DidRenameFiles, DidSaveTextDocument, LogMessage,
    Notification, ShowMessage}, request::{Completion, DocumentSymbolRequest, GotoDeclaration, GotoDeclarationResponse, GotoDefinition, HoverRequest, References, Request, ResolveCompletionItem, SemanticTokensFullRequest, Shutdown, SignatureHelpRequest, WorkspaceSymbolRequest, WorkspaceSymbolResolve}};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use tracing::{error, info, warn};
use crate::{constants::{DiagnosticSource, MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART}, core::{build_scheduler::BuildScheduler, entry_point::EntryPointMgr, file_mgr::{FileInfo, FileMgr}, model::ModelMgr, symbols::{storage::SymbolTable, symbol_table_impl::MemberCache}, tsserver_bridge::TsDiagnostic}, create_session, lsp_types_custom::{ConfigDiagnosticAction, ConfigDiagnosticMessage}};

use crate::{core::{file_mgr::NoqaInfo, odoo::{Odoo, OdooNotification, RequestYield, SyncOdoo}}, server::ServerError, utils::PathSanitizer, S};


/// Ids of the requests that the server sends keep their prefix on the way to the client: the server thread tells them apart by it
/// (numbers: the client answers with the number it was given, and `transport.rs` knows only numbers)
pub const ORPHAN_FROM: i32 = 1_000_000_000;
static NEXT_REQUEST: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(1);
static NEXT_ORPHAN: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(ORPHAN_FROM);

/// An id of a request that nobody waits for
pub fn is_orphan_id(id: &RequestId) -> bool {
    id_text(id).parse::<i32>().is_ok_and(|number| number >= ORPHAN_FROM)
}

pub struct SessionInfo<'a> {
    sender: Sender<Message>,
    receiver: Receiver<Message>,
    sender_to_main: Option<Sender<ThreadMessage>>,
    pub sync_odoo: &'a mut SyncOdoo,
    delayed_process_sender: Option<Sender<DelayedProcessingMessage>>,
    pub noqas_stack: Vec<NoqaInfo>,
    pub current_noqa: NoqaInfo,
}

impl <'a> SessionInfo<'a> {
    pub fn new(sync_odoo: &'a mut SyncOdoo) -> Self {
        let (s, r) = crossbeam_channel::unbounded();
        Self {
            sender: s,
            receiver: r,
            sender_to_main: None,
            sync_odoo,
            delayed_process_sender: None,
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        }
    }

    pub fn log_message(&self, msg_type: MessageType, msg: String) {
        if let Err(e) = self.sender.send(
            Message::Notification(lsp_server::Notification{
                method: LogMessage::METHOD.to_string(),
                params: serde_json::to_value(&LogMessageParams{typ: msg_type, message: msg}).unwrap()
            })
        )
            && !self.sync_odoo.terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst) {
                panic!("Failed to send log_message ({:?}), but server is not shutting down", e);
            }
    }

    /// Clone of the outgoing message channel. Lets a helper emit notifications
    /// without borrowing the whole session — e.g. from a `Drop` impl.
    pub fn clone_sender(&self) -> Sender<Message> {
        self.sender.clone()
    }

    /// Test-only: counts restart notifications and drains out the rest
    pub fn test_drain_restart_notifications(&self) -> usize {
        self.receiver.try_iter()
            .filter(|msg| matches!(msg, Message::Notification(n) if n.method == OdooNotification::RestartNeeded.as_str()))
            .count()
    }

    /// Send a notification to the client using the given method and parameters via the session sender.
    /// Panics if the send fails and the server is not shutting down.
    pub fn send_notification<M: Into<&'static str>, T: Serialize>(&self, method: M, params: T) {
        let method = method.into();
        if let Err(e) = send_notification_via(&self.sender, method, params)
            && !self.sync_odoo.terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst)
        {
                panic!("Failed to send_notification({}), error: {:?}, but server is not shutting down", method, e);
        }
    }

    /// A problem the user has to act on: in the log of the server and in front of the user
    /// (`window/showMessage`), as a log alone is rarely opened.
    pub fn notify_user(&self, msg_type: MessageType, msg: String) {
        self.log_message(msg_type, msg.clone());
        self.show_message(msg_type, msg);
    }

    pub fn show_message(&self, msg_type: MessageType, msg: String) {
        if let Err(e) = self.sender.send(
            Message::Notification(lsp_server::Notification{
                method: ShowMessage::METHOD.to_string(),
                params: serde_json::to_value(&ShowMessageParams{typ: msg_type, message: msg}).unwrap()
            })
        )
            && !self.sync_odoo.terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst) {
                panic!("Failed to send show_message ({:?}), but server is not shutting down", e);
            }
    }

    /// Send a request that nobody waits for (`workspace/applyEdit`). Its id says so (a number from `ORPHAN_FROM` up): the server thread reads the
    /// answer by that id when it comes and shows a refusal, so no thread of the server ever takes it for the answer of another request.
    /// An answer that never comes costs nothing.
    pub fn send_request_no_wait<T: Serialize>(&self, method: &str, params: T) -> Result<(), ServerError> {
        let param = serde_json::to_value(params)?;
        let id = RequestId::from(NEXT_ORPHAN.fetch_add(1, std::sync::atomic::Ordering::SeqCst));
        self.sender.send(Message::Request(lsp_server::Request { id, method: S!(method), params: param }))
            .map_err(|e| ServerError::ServerError(format!("Failed to send request ({:?}) ", e)))
    }

    pub fn send_request<T: Serialize, U: DeserializeOwned>(&self, method: &str, params: T) -> Result<Option<U>, ServerError> {
        let param = serde_json::to_value(params)?;
        let id = RequestId::from(NEXT_REQUEST.fetch_add(1, std::sync::atomic::Ordering::SeqCst) % ORPHAN_FROM);
        if let Err(e) = self.sender.send(Message::Request(lsp_server::Request{
                id: id.clone(), //kept by the Server
                method: S!(method),
                params: param
        })) {
            return Err(ServerError::ServerError(format!("Failed to send request ({:?}) ", e)));
        }
        // only the answer with the id of this request is the answer: another one is a late answer of a request nobody waits for
        let received = loop {
            match self.receiver.recv() {
                Ok(Message::Response(r)) if r.id != id => warn!("Answer {} is not the answer of request {}, ignored", r.id, id),
                other => break other,
            }
        };
        match received {
            Ok(Message::Response(r)) => {
                //We can't check the response ID because it is set by Server. This is the reason Server must check that the id is correct.
                if let Some(resp_error) = r.error {
                    error!("Got error for response of {}: {}", method, resp_error.message);
                    Err(ServerError::ResponseError(resp_error))
                } else {
                    match r.result {
                        Some(res) => {
                            let serialized = serde_json::from_value(res);
                            match serialized {
                                Ok(content) => {Ok(content)},
                                Err(e) => Err(ServerError::Serialization(e))
                            }
                        },
                        None => {Ok(None)},
                    }
                }
            },
            Ok(Message::Request(r)) => {
                if r.method == Shutdown::METHOD {
                    return Err(ServerError::ServerError("Server is shutting down, cancelling request".to_string()));
                }
                Err(ServerError::ServerError("Not a Response.".to_string()))
            }
            Ok(_) => Err(ServerError::ServerError("Not a Response.".to_string())),
            Err(_) => Err(ServerError::ServerError("Server disconnected".to_string())),
        }
    }

    pub fn send_config_diagnostic(&self, action: ConfigDiagnosticAction, messages: &[ConfigDiagnosticMessage]) {
        self.send_notification(OdooNotification::DiagnosticConfig, serde_json::json!({
            "action": action.as_str(),
            "messages": messages
        }));
    }

    /*
    * Request an update of the file in the index.
    * path: path of the file
    * forced_delay: indicate that we want to force a delay
     */
    pub fn request_update_file_index(session: &mut SessionInfo, path: &Path, forced_delay: bool) {
        if forced_delay {
            session.sync_odoo.watched_file_updates += 1;
        }
        if session.sync_odoo.watched_file_updates > MAX_WATCHED_FILES_UPDATES_BEFORE_RESTART {
            let _ = session.delayed_process_sender.as_ref().unwrap().send(DelayedProcessingMessage::RESTART);
            FileInfo::release_all_diagnostics(session);
            return;
        }
        // a dependency removed from a manifest, a module deleted: the closure may have shrunk
        if path.file_name().is_some_and(|n| n == "__manifest__.py") || !path.exists() {
            session.sync_odoo.closure_may_shrink = true;
        }
        SyncOdoo::unload_path(session, path);
        Odoo::on_new_path(session, &path.sanitize_cow());
        if path.extension().is_some_and(|ext| ext == "js" || ext == "ts") {
            SyncOdoo::revalidate_js_import_dependents(session);
        }
        // Without the delayed processing thread (tests, --parse), nothing would process a delayed rebuild
        if session.delayed_process_sender.is_none() {
            BuildScheduler::process_rebuilds(session, false);
            return;
        }
        if !forced_delay && !session.sync_odoo.need_rebuild
            && BuildScheduler::get_rebuild_queue_size(session) < 10 {
                BuildScheduler::process_rebuilds(session, false);
                return;
            }
        let _ = session.delayed_process_sender.as_ref().unwrap().send(DelayedProcessingMessage::PROCESS(std::time::Instant::now()));
    }

    /// A delayed rebuild can be requested (not in a test or the CLI, which have no thread for it).
    pub fn has_delayed_rebuilds(&self) -> bool {
        self.delayed_process_sender.is_some()
    }

    pub fn request_delayed_rebuild(&self) {
        if let Some(sender) = &self.delayed_process_sender {
            let _ = sender.send(DelayedProcessingMessage::PROCESS(std::time::Instant::now()));
        }
    }

    pub fn update_delay_thread_delay_duration(&self, delay_ms: u64) {
        if let Some(sender) = &self.delayed_process_sender {
            let _ = sender.send(DelayedProcessingMessage::UPDATE_DELAY(delay_ms));
        }
    }

    /* use it for test or tools, that do not need to connect to the server, and only want a fake session to use SyncOdoo */
    pub fn new_from_custom_channel(sender: Sender<Message>, receiver: Receiver<Message>, sender_to_main: Option<Sender<ThreadMessage>>, sync_odoo: &'a mut SyncOdoo) -> Self {
        Self {
            sender,
            receiver,
            sender_to_main,
            sync_odoo,
            delayed_process_sender: None,
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        }
    }

    pub fn clone_sender_to_main(&self) -> Option<Sender<ThreadMessage>> {
        self.sender_to_main.clone()
    }

    /**
     * Should only be used for tests, when sender is connected to the receiver, to verify messages that has been sent.
     */
    pub fn _consume_message(&self) -> Option<Message> {
        match self.receiver.try_recv() {
            Ok(msg) => Some(msg),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => {
                error!("Session channel disconnected");
                None
            }
        }
    }

    /// Get a immutable reference to the symbol table
    pub fn st(&self) -> &SymbolTable {
        &self.sync_odoo.symbol_table
    }

    /// Get a mutable reference to the symbol table
    pub fn st_mut(&mut self) -> &mut SymbolTable {
        &mut self.sync_odoo.symbol_table
    }

    /// Get a immutable reference to the model manager
    pub fn model_mgr(&self) -> &ModelMgr {
        &self.sync_odoo.model_mgr
    }

    /// Get a mutable reference to the model manager
    pub fn model_mgr_mut(&mut self) -> &mut ModelMgr {
        &mut self.sync_odoo.model_mgr
    }

    pub fn file_mgr(&self) -> &FileMgr {
        &self.sync_odoo.file_mgr
    }

    pub fn file_mgr_mut(&mut self) -> &mut FileMgr {
        &mut self.sync_odoo.file_mgr
    }

    pub fn ep_mgr(&self) -> &EntryPointMgr {
        &self.sync_odoo.entry_point_mgr
    }

    pub fn ep_mgr_mut(&mut self) -> &mut EntryPointMgr {
        &mut self.sync_odoo.entry_point_mgr
    }

}

/// Send a notification to the client using the given method and parameters via the provided sender.
pub fn send_notification_via<T: Serialize>(sender: &Sender<Message>, method: &str, params: T) -> Result<(), Box<dyn std::error::Error>> {
    let param = serde_json::to_value(params);
    let Ok(param) = param else {
        error!("Unable to serialize parameters for method {}", method);
        return Err(Box::<dyn std::error::Error>::from(format!("Unable to serialize parameters for method {}", method)));
    };
    sender.send(
        Message::Notification(lsp_server::Notification{
            method: method.to_string(),
            params: param
        }
    )).map_err(Box::<dyn std::error::Error>::from)
}

/// The parameters of a request, or the error it is answered with.
pub fn read_params<T: DeserializeOwned>(params: Value) -> Result<T, ResponseError> {
    serde_json::from_value(params).map_err(|e| ResponseError { code: ErrorCode::InvalidParams as i32, message: e.to_string(), data: None })
}

/// The parameters of a notification: one that cannot be read is ignored, there is nothing to answer.
fn read_notification<T: DeserializeOwned>(method: &str, params: Value) -> Option<T> {
    serde_json::from_value(params).map_err(|e| error!("Invalid parameters of the notification {method}, ignored: {e}")).ok()
}

fn to_value<T: Serialize + std::fmt::Debug>(result: Result<Option<T>, ResponseError>) -> (Option<Value>, Option<ResponseError>) {
    let value = match &result {
        Ok(Some(r)) => Some(serde_json::json!(r)),
        Ok(None) => Some(serde_json::Value::Null),
        Err(_) => None
    };
    let error = result.err();
    (value, error)
}

fn to_value_not_null<T: Serialize + std::fmt::Debug>(result: Result<T, ResponseError>) -> (Option<Value>, Option<ResponseError>) {
    let value = match &result {
        Ok(r) => Some(serde_json::json!(r)),
        Err(_) => None
    };
    let error = result.err();
    (value, error)
}

#[derive(Debug)]
pub struct UpdateFileIndexData {
    pub path: PathBuf,
    pub time: Instant,
    pub forced_delay: bool,
}

pub struct TsServerDiagnostics {
    pub file: String,
    pub diagnostic_level: DiagnosticSource,
    pub diagnostics: Vec<TsDiagnostic>,
}

pub enum ThreadMessage {
    LSPMessage(Message),
    TsServerDiagnostics(TsServerDiagnostics),
    /// TypeScript died too often and is given up: what to tell the user
    TsServerStopped(String),
}

#[allow(non_camel_case_types)]
#[derive(Debug)]
pub enum DelayedProcessingMessage {
    PROCESS(Instant), //Process rebuilds after delay
    RESTART, //Ask to restart server when no busy or git locked
    UPDATE_DELAY(u64), //update the delay time
    EXIT, //exit the thread
}

fn restart_server(sync_odoo: &Arc<Mutex<SyncOdoo>>, sender_session: &Sender<Message>, receiver_session: &Receiver<Message>, delayed_process_sender: &Sender<DelayedProcessingMessage>) {
    let message = "Too many requests, possible change of branch, restarting Odoo LS";
    info!(message);
    {
        let session = SessionInfo{
            sender: sender_session.clone(),
            receiver: receiver_session.clone(),
            sender_to_main: None,
            sync_odoo: &mut sync_odoo.lock().unwrap_or_else(|e| {
                if sync_odoo.is_poisoned() && e.get_ref().terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst) {
                    e.into_inner()
                } else {
                    panic!("sync_odoo lock poisoned: {}", e)
                }
            }),
            delayed_process_sender: Some(delayed_process_sender.clone()),
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        };
        session.send_notification(OdooNotification::RestartNeeded, ());
    }
}

fn notify_git_lock(sync_odoo: &Arc<Mutex<SyncOdoo>>, sender_session: &Sender<Message>, receiver_session: &Receiver<Message>, delayed_process_sender: &Sender<DelayedProcessingMessage>, status: &str) {
    {
        let session = SessionInfo{
            sender: sender_session.clone(),
            receiver: receiver_session.clone(),
            sender_to_main: None,
            sync_odoo: &mut sync_odoo.lock().unwrap(),
            delayed_process_sender: Some(delayed_process_sender.clone()),
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        };
        error!("Git index lock detected, notifying client: {}", status);
        session.send_notification(OdooNotification::LoadingStatusUpdate, status);
    }
}

pub fn delayed_changes_process_thread(sender_session: Sender<Message>, receiver_session: Receiver<Message>, receiver: Receiver<DelayedProcessingMessage>, sync_odoo: Arc<Mutex<SyncOdoo>>, delayed_process_sender: Sender<DelayedProcessingMessage>) {
    const MAX_DELAY: u64 = 15000;
    const MIN_DELAY: u64 = 1000;
    let mut config_delay = std::time::Duration::from_millis(sync_odoo.lock().unwrap().config.auto_refresh_delay().clamp(MIN_DELAY, MAX_DELAY));
    let mut to_wait = config_delay;
    let mut got_process = false;
    let mut waiting_restart = false;
    loop {
        let msg = receiver.recv_timeout(to_wait);
        // Check if immediate reaction is needed, else add the message to the list
        match msg {
            Ok(DelayedProcessingMessage::RESTART) => {
                let main_entry_path = sync_odoo.lock().unwrap().config.odoo_path().as_ref().cloned(); //avoid keeping lock
                if let Some(main_entry_path) = main_entry_path {
                    let index_lock_path = Path::new(&main_entry_path).join(".git").join("index.lock");
                    let mut notified = false;
                    while index_lock_path.exists(){
                        if !notified {
                            notify_git_lock(&sync_odoo, &sender_session, &receiver_session, &delayed_process_sender, "git_locked");
                            notified = true;
                        }
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                    if notified {
                        notify_git_lock(&sync_odoo, &sender_session, &receiver_session, &delayed_process_sender, "stop");
                    }
                }
                if !waiting_restart {
                    waiting_restart = true;
                    restart_server(&sync_odoo, &sender_session, &receiver_session, &delayed_process_sender);
                }
                continue;
            }
            Ok(DelayedProcessingMessage::PROCESS(p)) => {
                got_process = true;
                to_wait = p + config_delay - std::time::Instant::now();
                continue;
            }
            Ok(DelayedProcessingMessage::UPDATE_DELAY(d)) => {
                config_delay = std::time::Duration::from_millis(d.clamp(MIN_DELAY, MAX_DELAY));
                to_wait = config_delay;
                continue;
            }
            Ok(DelayedProcessingMessage::EXIT) => {
                return;
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                // inactivity timeout, process messages
                to_wait = config_delay; //reset timer, as maybe a previous process call set it to 0
            },
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                error!("Delayed processing channel disconnected, exiting thread");
                return;
            },
        }
        if waiting_restart {
            continue;
        }
        if got_process{
            got_process = false;
            let mut session = SessionInfo{
                sender: sender_session.clone(),
                receiver: receiver_session.clone(),
                sender_to_main: None,
                sync_odoo: &mut sync_odoo.lock().unwrap(),
                delayed_process_sender: Some(delayed_process_sender.clone()),
                noqas_stack: vec![],
                current_noqa: NoqaInfo::None,
            };
            info!("Processing delayed file changes...");
            BuildScheduler::process_rebuilds(&mut session, false);
        }
    }
}

/// The notifications of the editor that change the text of the documents (typing): one that
/// waits stops a running Find References (`ContentModified`). The other notifications that change
/// the files or the configuration (save, watched files, which an IDE sends on its own) wait for
/// its answer.
const DOCUMENT_CHANGES: [&str; 3] = [DidOpenTextDocument::METHOD, DidChangeTextDocument::METHOD, DidCloseTextDocument::METHOD];

/// The notifications that an inline request may overtake: they stay in the buffer and are
/// processed after the answer of the Find References, in their order.
const OVERTAKEN_NOTIFICATIONS: [&str; 2] = [DidSaveTextDocument::METHOD, DidChangeWatchedFiles::METHOD];

/// The requests answered at the safe points of a running Find References
/// (`serve_inline_requests`): they read the symbols and build nothing but functions on demand.
const INLINE_REQUESTS: [&str; 8] = [
    HoverRequest::METHOD, Completion::METHOD, ResolveCompletionItem::METHOD, GotoDefinition::METHOD,
    GotoDeclaration::METHOD, SignatureHelpRequest::METHOD, DocumentSymbolRequest::METHOD, SemanticTokensFullRequest::METHOD,
];

/// The messages that wait for the message processor: those of its channel and those it already
/// took (`message_processor_thread_main`), in their order. A long request reads them at its safe
/// points (`SyncOdoo::yield_point`), on the thread of the processor.
pub struct MessageInbox {
    receiver: Receiver<ThreadMessage>,
    buffer: Arc<Mutex<VecDeque<ThreadMessage>>>,
}

impl std::fmt::Debug for MessageInbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MessageInbox").field("waiting", &self.buffer.try_lock().map(|b| b.len()).ok()).finish()
    }
}

impl MessageInbox {
    /// Move the messages of the channel into the buffer, where the processor takes them.
    fn drain(&self) {
        let mut buffer = self.buffer.lock().unwrap();
        while let Ok(msg) = self.receiver.try_recv() {
            // the exit does not wait behind the messages that are already buffered
            if matches!(&msg, ThreadMessage::LSPMessage(Message::Notification(n)) if n.method.as_str() == Shutdown::METHOD) {
                buffer.push_front(msg);
            } else {
                buffer.push_back(msg);
            }
        }
    }

    /// The `Shutdown` notification waits (`drain` puts it first).
    pub fn has_shutdown(&self) -> bool {
        self.drain();
        self.buffer.lock().unwrap().iter().any(|msg| {
            matches!(msg, ThreadMessage::LSPMessage(Message::Notification(n)) if n.method.as_str() == Shutdown::METHOD)
        })
    }

    /// A notification that changes the text of the documents waits.
    pub fn has_document_change(&self) -> bool {
        self.drain();
        self.buffer.lock().unwrap().iter().any(|msg| {
            matches!(msg, ThreadMessage::LSPMessage(Message::Notification(n)) if DOCUMENT_CHANGES.contains(&n.method.as_str()))
        })
    }
}

/// At a safe point of a running Find References (`SyncOdoo::yield_point`): answer the requests of
/// `INLINE_REQUESTS` that wait in the processor's buffer, in their order (only `OVERTAKEN_NOTIFICATIONS`
/// may stand before them), and stop at the first other message (another notification, another request), which waits for the answer of the
/// Find References with all that follows it. Each is answered from the current state, as the
/// processor would answer it, with its own id, but without the rebuild before it: the rebuilds,
/// the loading of modules and the safe points do nothing meanwhile (`serving_inline`), so the
/// queues and the `import_cache` of the interrupted rebuild stay as they are.
pub fn serve_inline_requests(session: &mut SessionInfo) {
    let Some(inbox) = session.sync_odoo.message_inbox.as_ref() else {
        return;
    };
    let buffer = inbox.buffer.clone();
    loop {
        if let Some(inbox) = session.sync_odoo.message_inbox.as_ref() {
            inbox.drain();
        }
        let request = {
            let mut buffer = buffer.lock().unwrap();
            // the notifications of `OVERTAKEN_NOTIFICATIONS` in front of a request stay in the buffer
            let mut found = None;
            for (index, msg) in buffer.iter().enumerate() {
                match msg {
                    ThreadMessage::LSPMessage(Message::Request(r)) if INLINE_REQUESTS.contains(&r.method.as_str()) => {
                        found = Some(index);
                        break;
                    },
                    ThreadMessage::LSPMessage(Message::Notification(n)) if OVERTAKEN_NOTIFICATIONS.contains(&n.method.as_str()) => {},
                    _ => break,
                }
            }
            let Some(index) = found else { return };
            let Some(ThreadMessage::LSPMessage(Message::Request(r))) = buffer.remove(index) else { unreachable!() };
            r
        };
        // between two files of the visit, two build items or two modules: no search is recording
        debug_assert!(session.sync_odoo.evaluation_search.is_none(), "a request answered while a search records");
        let outer_request = session.sync_odoo.current_request_id.replace(request.id.clone());
        // the symbols may change (functions built on demand): the cache of the search starts empty again after it
        let member_cache = MemberCache::suspend(session);
        session.sync_odoo.serving_inline = true;
        let (value, error) = answer_inline_request(session, &request.method, request.params);
        session.sync_odoo.serving_inline = false;
        MemberCache::resume(session, member_cache);
        session.sync_odoo.current_request_id = outer_request;
        session.sync_odoo.running_request_ids.lock().unwrap().retain(|id| id != &request.id);
        if let Err(e) = session.sender.send(Message::Response(Response { id: request.id, result: value, error }))
            && !session.sync_odoo.terminate_rebuild.load(std::sync::atomic::Ordering::SeqCst) {
            panic!("Failed to send the answer of an inline request ({:?}), but server is not shutting down", e);
        }
    }
}

/// The answer to a request of `INLINE_REQUESTS`, as `message_processor_thread_main` gives it, without the rebuild.
fn answer_inline_request(session: &mut SessionInfo, method: &str, params: Value) -> (Option<Value>, Option<ResponseError>) {
    match method {
        HoverRequest::METHOD => to_value::<Hover>(read_params(params).and_then(|params| Odoo::handle_hover(session, params))),
        GotoDefinition::METHOD => to_value::<GotoDefinitionResponse>(read_params(params).and_then(|params| Odoo::handle_goto_definition(session, params))),
        GotoDeclaration::METHOD => to_value::<GotoDeclarationResponse>(read_params(params).and_then(|params| Odoo::handle_goto_declaration(session, params))),
        DocumentSymbolRequest::METHOD => to_value::<DocumentSymbolResponse>(read_params(params).and_then(|params| Odoo::handle_document_symbols(session, params))),
        Completion::METHOD => to_value::<CompletionResponse>(read_params(params).and_then(|params| Odoo::handle_autocomplete(session, params))),
        ResolveCompletionItem::METHOD => to_value_not_null::<CompletionItem>(read_params(params).and_then(|params| Odoo::handle_completion_resolve(session, params))),
        SemanticTokensFullRequest::METHOD => to_value::<SemanticTokensResult>(read_params(params).and_then(|params| Odoo::handle_semantic_tokens(session, params))),
        _ => crate::features::lsp_requests::dispatch(session, method, params).unwrap_or((None, None)),
    }
}

pub fn message_processor_thread_main(sync_odoo: Arc<Mutex<SyncOdoo>>,
    generic_receiver_to_main: Receiver<ThreadMessage>,
    generic_sender_to_main: Sender<ThreadMessage>,
    sender_to_s: Sender<Message>,
    receiver_to_s: Receiver<Message>,
    delayed_process_sender: Sender<DelayedProcessingMessage>,
    running_request_ids: Arc<Mutex<Vec<RequestId>>>)
{
    // shared with the safe points of a long request (`MessageInbox`), on this thread only
    let buffer = Arc::new(Mutex::new(VecDeque::new()));
    sync_odoo.lock().unwrap().message_inbox = Some(MessageInbox { receiver: generic_receiver_to_main.clone(), buffer: buffer.clone() });
    loop {
        // Drain all available messages into buffer
        loop {
            let maybe_msg = generic_receiver_to_main.try_recv();
            match maybe_msg {
                Ok(msg) => {
                    // Check for shutdown
                    if matches!(&msg, ThreadMessage::LSPMessage(Message::Notification(n)) if n.method.as_str() == Shutdown::METHOD) {
                        warn!("Main thread - got shutdown.");
                        return;
                    }
                    buffer.lock().unwrap().push_back(msg);
                },
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    error!("Generic channel disconnected, exiting thread");
                    return;
                }
            }
        }
        // If buffer is empty, block for next message so we do not busy wait
        if buffer.lock().unwrap().is_empty() {
            match generic_receiver_to_main.recv() {
                Ok(msg) => {
                    // Check for shutdown
                    if matches!(&msg, ThreadMessage::LSPMessage(Message::Notification(n)) if n.method.as_str() == Shutdown::METHOD) {
                        warn!("Main thread - got shutdown.");
                        return;
                    }
                    buffer.lock().unwrap().push_back(msg);
                },
                Err(_) => {
                    error!("Got an RecvError, exiting thread");
                    break;
                }
            }
        }
        // Process buffered messages (the buffer is not locked while a message is processed)
        let next = buffer.lock().unwrap().pop_front();
        if let Some(msg) = next {
            // Between two messages nothing is borrowed: keep cached ASTs within budget.
            {
                let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                FileMgr::enforce_ast_budget(&mut session);
            }
            match msg {
                ThreadMessage::LSPMessage(Message::Request(r)) => {
                    sync_odoo.lock().unwrap().current_request_id = Some(r.id.clone());
                    let (value, error) = match r.method.as_str() {
                        HoverRequest::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            to_value::<Hover>(read_params(r.params).and_then(|params| Odoo::handle_hover(&mut session, params)))
                        },
                        GotoDefinition::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            to_value::<GotoDefinitionResponse>(read_params(r.params).and_then(|params| Odoo::handle_goto_definition(&mut session, params)))
                        },
                        GotoDeclaration::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            to_value::<GotoDeclarationResponse>(read_params(r.params).and_then(|params| Odoo::handle_goto_declaration(&mut session, params)))
                        },
                        References::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            // its rebuild stops at the safe points too (cancelled, documents changed): `handle_references` answers why
                            session.sync_odoo.request_yield = Some(RequestYield::References);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            let answer = to_value::<Vec<Location>>(read_params(r.params).and_then(|params| Odoo::handle_references(&mut session, params)));
                            session.sync_odoo.request_yield = None;
                            session.sync_odoo.request_abort = None;
                            answer
                        },
                        DocumentSymbolRequest::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            to_value::<DocumentSymbolResponse>(read_params(r.params).and_then(|params| Odoo::handle_document_symbols(&mut session, params)))
                        },
                        WorkspaceSymbolRequest::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            to_value::<WorkspaceSymbolResponse>(read_params(r.params).and_then(|params| Odoo::handle_workspace_symbols(&mut session, params)))
                        },
                        WorkspaceSymbolResolve::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            to_value_not_null::<WorkspaceSymbol>(read_params(r.params).and_then(|params| Odoo::handle_workspace_symbols_resolve(&mut session, params)))
                        },
                        Completion::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            to_value::<CompletionResponse>(read_params(r.params).and_then(|params| Odoo::handle_autocomplete(&mut session, params)))
                        },
                        ResolveCompletionItem::METHOD => {
                            // No rebuild: resolving only re-queries tsserver about an item it
                            // already handed us, and the client is blocked on the answer.
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            to_value_not_null::<CompletionItem>(read_params(r.params).and_then(|params| Odoo::handle_completion_resolve(&mut session, params)))
                        },
                        SemanticTokensFullRequest::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            to_value::<SemanticTokensResult>(read_params(r.params).and_then(|params| Odoo::handle_semantic_tokens(&mut session, params)))
                        },
                        method if crate::features::lsp_requests::METHODS.contains(&method) => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            if crate::features::lsp_requests::needs_rebuild(method) {
                                BuildScheduler::process_rebuilds(&mut session, true);
                            }
                            crate::features::lsp_requests::dispatch(&mut session, method, r.params).unwrap_or((None, None))
                        },
                        _ => {error!("Request not handled by main thread: {}", r.method); (None, Some(ResponseError{
                            code: 1,
                            message: S!("Request not handled by the server"),
                            data: None
                        }))}
                    };
                    sync_odoo.lock().unwrap().current_request_id = None;
                    running_request_ids.lock().unwrap().retain(|id| id != &r.id);
                    sender_to_s.send(Message::Response(Response { id: r.id, result: value, error })).unwrap();
                },
                ThreadMessage::LSPMessage(Message::Notification(n)) => {
                    match n.method.as_str() {
                        DidOpenTextDocument::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_open(&mut session, params);
                            }
                        }
                        DidChangeConfiguration::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_change_configuration(&mut session, params);
                            }
                        }
                        DidChangeWorkspaceFolders::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_change_workspace_folders(&mut session, params);
                            }
                        }
                        DidChangeTextDocument::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_change(&mut session, params);
                            }
                        }
                        DidCloseTextDocument::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_close(&mut session, params);
                            }
                        }
                        DidSaveTextDocument::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, false);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_save(&mut session, params);
                            }
                        }
                        DidRenameFiles::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_rename(&mut session, params);
                            }
                        }
                        DidCreateFiles::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_create(&mut session, params);
                            }
                        }
                        DidDeleteFiles::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_delete(&mut session, params);
                            }
                        }
                        DidChangeWatchedFiles::METHOD => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            BuildScheduler::process_rebuilds(&mut session, true);
                            if let Some(params) = read_notification(&n.method, n.params) {
                                Odoo::handle_did_change_watched_files(&mut session, params);
                            }
                        }
                        "custom/server/register_capabilities" => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            Odoo::register_capabilities(&mut session);
                        }
                        "custom/server/init" => {
                            let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                            Odoo::init(&mut session);
                        }
                        Shutdown::METHOD => { warn!("Main thread - got shutdown."); return;} // should be already caught
                        _ => {error!("Notification not handled by main thread: {}", n.method)}
                    }
                },
                ThreadMessage::LSPMessage(Message::Response(_)) => {
                    error!("Error: Responses should not arrives in generic channel. Exiting thread");
                    return;
                }
                ThreadMessage::TsServerDiagnostics(msg) => {
                    let mut session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                    Odoo::handle_tsserver_new_diagnostics(&mut session, msg);
                },
                ThreadMessage::TsServerStopped(msg) => {
                    let session = create_session!(sender_to_s, receiver_to_s, Some(generic_sender_to_main.clone()), sync_odoo, delayed_process_sender);
                    session.notify_user(MessageType::WARNING, msg);
                },
            }
        }
    }
}

#[macro_export]
macro_rules! create_session {
    ($sender:expr, $receiver:expr, $sender_to_main:expr, $sync_odoo:expr, $delayed_sender:expr) => {{
        SessionInfo {
            sender: $sender.clone(),
            receiver: $receiver.clone(),
            sender_to_main: $sender_to_main,
            sync_odoo: &mut $sync_odoo.lock().unwrap(),
            delayed_process_sender: Some($delayed_sender.clone()),
            noqas_stack: vec![],
            current_noqa: NoqaInfo::None,
        }
    }};
}

/// The text of a string id (`Display` of a request id writes it in quotes); a number gives its digits
pub fn id_text(id: &RequestId) -> String {
    match serde_json::to_value(id) {
        Ok(Value::String(text)) => text,
        Ok(other) => other.to_string(),
        Err(_) => String::new(),
    }
}

/// Why a client did not take an edit that the server sent (`workspace/applyEdit`): an error, or `applied: false`
pub fn refusal_of(r: &Response) -> Option<String> {
    r.error.as_ref().map(|e| e.message.clone()).or_else(|| {
        r.result.as_ref().and_then(|result| (result.get("applied").and_then(Value::as_bool) == Some(false))
            .then(|| result.get("failureReason").and_then(Value::as_str).unwrap_or("the client did not apply it").to_string()))
    })
}

#[cfg(test)]
mod request_tests {
    use super::*;
    use crate::core::odoo::SyncOdoo;

    fn answer(id: RequestId, result: Value) -> Message {
        Message::Response(Response { id, result: Some(result), error: None })
    }

    /// A late answer of another request is never taken for the answer of the request that waits
    #[test]
    fn a_request_takes_only_the_answer_with_its_id() {
        let mut sync_odoo = SyncOdoo::new();
        let (s, out) = crossbeam_channel::unbounded();
        let (client, receiver) = crossbeam_channel::unbounded();
        let session = SessionInfo::new_from_custom_channel(s, receiver, None, &mut sync_odoo);
        // an edit that nobody waits for, and the client answers the later request first, and the edit after it
        session.send_request_no_wait("workspace/applyEdit", serde_json::json!({})).unwrap();
        let Message::Request(edit) = out.recv().unwrap() else { panic!("not a request") };
        assert!(is_orphan_id(&edit.id));
        let waiting = std::thread::spawn({
            let client = client.clone();
            move || {
                let Message::Request(asked) = out.recv_timeout(std::time::Duration::from_secs(10)).unwrap() else { panic!("not a request") };
                client.send(answer(RequestId::from(999_999), serde_json::json!({"applied": false}))).unwrap();
                client.send(answer(edit.id, serde_json::json!({"applied": false}))).unwrap();
                client.send(answer(asked.id, serde_json::json!({"mine": true}))).unwrap();
            }
        });
        let result: Option<Value> = session.send_request("window/workDoneProgress/create", serde_json::json!({})).unwrap();
        waiting.join().unwrap();
        assert_eq!(result, Some(serde_json::json!({"mine": true})));
    }

    /// An edit whose answer never comes blocks nothing
    #[test]
    fn an_edit_without_an_answer_blocks_nothing() {
        let mut sync_odoo = SyncOdoo::new();
        let (s, out) = crossbeam_channel::unbounded();
        let (client, receiver) = crossbeam_channel::unbounded();
        let session = SessionInfo::new_from_custom_channel(s, receiver, None, &mut sync_odoo);
        session.send_request_no_wait("workspace/applyEdit", serde_json::json!({})).unwrap();
        session.send_request_no_wait("workspace/applyEdit", serde_json::json!({})).unwrap();
        let _ = (out.recv().unwrap(), out.recv().unwrap());
        let waiting = std::thread::spawn(move || {
            let Message::Request(asked) = out.recv_timeout(std::time::Duration::from_secs(10)).unwrap() else { panic!("not a request") };
            client.send(answer(asked.id, Value::Null)).unwrap();
        });
        let result: Option<Value> = session.send_request("workspace/diagnostic/refresh", serde_json::json!({})).unwrap();
        waiting.join().unwrap();
        assert_eq!(result, None);
    }

    #[test]
    fn a_refusal_is_told_and_an_edit_that_was_applied_is_not() {
        let applied = Response { id: RequestId::from("a".to_string()), result: Some(serde_json::json!({"applied": true})), error: None };
        let refused = Response { id: RequestId::from("b".to_string()), result: Some(serde_json::json!({"applied": false, "failureReason": "stale"})), error: None };
        let broken = Response { id: RequestId::from("c".to_string()), result: None, error: Some(ResponseError { code: -1, message: "no".to_string(), data: None }) };
        assert_eq!(refusal_of(&applied), None);
        assert_eq!(refusal_of(&refused), Some("stale".to_string()));
        assert_eq!(refusal_of(&broken), Some("no".to_string()));
    }
}
