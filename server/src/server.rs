use std::{io::Error, panic, sync::{Arc, Mutex, atomic::AtomicBool}, thread::JoinHandle};

use crossbeam_channel::{Receiver, Select, Sender};
use lsp_server::{Connection, Message, ProtocolError, RequestId, ResponseError};
use lsp_types::{CancelParams, CompletionOptions, DeclarationOptions, DefinitionOptions, DocumentSymbolOptions, FileOperationFilter, FileOperationPattern, FileOperationRegistrationOptions, HoverProviderCapability, InitializeParams, InitializeResult, OneOf, ReferencesOptions, SaveOptions, ServerCapabilities, ServerInfo, TextDocumentSyncCapability, TextDocumentSyncKind, TextDocumentSyncOptions, WorkDoneProgressOptions, WorkspaceFileOperationsServerCapabilities, WorkspaceFoldersServerCapabilities, WorkspaceServerCapabilities, WorkspaceSymbolOptions, notification::{Cancel, DidChangeConfiguration, DidChangeTextDocument, DidChangeWatchedFiles, DidChangeWorkspaceFolders, DidCloseTextDocument, DidCreateFiles, DidDeleteFiles, DidOpenTextDocument, DidRenameFiles, DidSaveTextDocument, Notification}, request::{Completion, DocumentSymbolRequest, GotoDeclaration, GotoDefinition, HoverRequest, References, Request, ResolveCompletionItem, Shutdown, WorkspaceSymbolRequest, WorkspaceSymbolResolve, SemanticTokensFullRequest}};
use crate::features::semantic_tokens::SemanticTokensFeature;
use ruff_source_file::PositionEncoding;
use serde_json::json;
#[cfg(target_os = "linux")]
use nix;
use tracing::{error, info, warn};

use crate::{S, constants::{BUILD_STACK_SIZE, DEBUG_THREADS, EXTENSION_VERSION}, core::odoo::{OdooNotification, SyncOdoo}, crash_buffer, threads::{DelayedProcessingMessage, ThreadMessage, delayed_changes_process_thread, message_processor_thread_main}};


/**
 * Server handle connection between the client and the extension.
 * It can create a connection through io or tcp.
 *
 */
pub struct Server {
    pub connection: Option<Connection>,
    client_process_id: u32,
    receivers_w_to_s: Vec<Receiver<Message>>,
    /// The requests of the server the client has not answered.
    sent_request_ids: std::collections::HashSet<RequestId>,
    main_thread: JoinHandle<()>,
    /// Specific channel to threads, to handle responses (main -> s -> client and back).
    /// The only Sender of it: `shutdown_threads` drops it, so a thread that still waits for an answer gets a disconnect instead of blocking forever.
    response_sender_to_main: Option<Sender<Message>>,
    generic_sender_to_main: Sender<ThreadMessage>, //channel server to main threads. Will handle new request message (client -> s -> main and back)
    delayed_process_thread: JoinHandle<()>,
    sender_to_delayed_process: Sender<DelayedProcessingMessage>, //unique channel to delayed process thread
    sync_odoo: Arc<Mutex<SyncOdoo>>,
    interrupt_rebuild_boolean: Arc<AtomicBool>, //ref to the one on sync_odoo
    terminate_rebuild_boolean: Arc<AtomicBool>, //ref to the one on sync_odoo
    running_request_ids: Arc<Mutex<Vec<RequestId>>>, //ref to the one on sync_odoo, but with dedicated mutex
}

#[derive(Debug)]

pub enum ServerError {
    ProtocolError(ProtocolError),
    Serialization(serde_json::Error),
    ServerError(String),
    ResponseError(ResponseError),
}

impl From<ProtocolError> for ServerError {
    fn from(error: ProtocolError) -> Self {
        ServerError::ProtocolError(error)
    }
}

impl From<serde_json::Error> for ServerError {
    fn from(error: serde_json::Error) -> Self {
        ServerError::Serialization(error)
    }
}

impl Server {

    pub fn new_tcp() -> Result<Self, Error> {
        Ok(Server::init(crate::transport::listen("127.0.0.1:2087")?))
    }

    pub fn new_stdio() -> Self {
        Server::init(crate::transport::stdio())
    }

    /**
     * Initialize the server, by creating the threads and channels for communication.
     * threads and channels:
     * main thread - process messages and handle requests.
     *    channel generic_to_main - channel to send requests and notifications to main thread. Sender available in a session, to send custom processing tasks
     *    channel response_to_main - channel to send specific response to a request to main thread. Receiver available in a session
     *    channel main_to_server - channel to send messages from main thread to server, then to client. Sender available in a session
     * delayed_process_thread - handle delayed processing of changes.
     *    channel server_to_delayed - channel to send messages from server to delayed process thread. Sender available in a session
     *    channel delayed_to_server - channel to send messages from delayed process thread to server, then to client.
     */
    fn init(conn: Connection) -> Self {
        let sync_odoo = Arc::new(Mutex::new(SyncOdoo::new()));
        let interrupt_rebuild_boolean = sync_odoo.lock().unwrap().interrupt_rebuild.clone();
        let terminate_rebuild_boolean = sync_odoo.lock().unwrap().terminate_rebuild.clone();
        let running_request_ids = sync_odoo.lock().unwrap().running_request_ids.clone();
        let mut receivers_w_to_s = vec![];
        let (sender_to_delayed_process, receiver_delayed_process) = crossbeam_channel::unbounded();
        let (generic_sender_to_main, generic_receiver_to_main) = crossbeam_channel::unbounded(); //unique channel to dispatch to any ready main thread
        let (response_sender_to_main, response_receiver_to_main) = crossbeam_channel::unbounded();
        let (sender_main_to_s, receiver_main_to_s) = crossbeam_channel::unbounded();
        receivers_w_to_s.push(receiver_main_to_s);

        let main_thread = {
            let sync_odoo = sync_odoo.clone();
            let sender_to_delayed_process = sender_to_delayed_process.clone();
            let running_request_ids = running_request_ids.clone();
            let generic_sender_to_main = generic_sender_to_main.clone();
            std::thread::Builder::new().stack_size(BUILD_STACK_SIZE).spawn(move || {
                message_processor_thread_main(sync_odoo, generic_receiver_to_main, generic_sender_to_main, sender_main_to_s.clone(), response_receiver_to_main.clone(), sender_to_delayed_process, running_request_ids);
            }).expect("Unable to start the message thread")
        };

        let (_, receiver_s_to_delayed) = crossbeam_channel::unbounded();
        let (sender_delayed_to_s, receiver_delayed_to_s) = crossbeam_channel::unbounded();
        receivers_w_to_s.push(receiver_delayed_to_s);
        let so = sync_odoo.clone();
        let delayed_process_sender_to_delayed_process = sender_to_delayed_process.clone();
        let delayed_process_thread = std::thread::Builder::new().stack_size(BUILD_STACK_SIZE).spawn(move || {
            delayed_changes_process_thread(sender_delayed_to_s, receiver_s_to_delayed, receiver_delayed_process, so, delayed_process_sender_to_delayed_process)
        }).expect("Unable to start the delayed process thread");
        Self {
            connection: Some(conn),
            client_process_id: 0,
            sent_request_ids: std::collections::HashSet::new(),
            receivers_w_to_s,
            main_thread,
            generic_sender_to_main,
            response_sender_to_main: Some(response_sender_to_main),
            sender_to_delayed_process,
            delayed_process_thread,
            sync_odoo,
            interrupt_rebuild_boolean,
            terminate_rebuild_boolean,
            running_request_ids,
        }
    }

    pub fn initialize(&mut self) -> Result<(), ServerError> {
        info!("Waiting for a connection...");
        let (id, raw_capabilities, initialize_params) = loop {
            let (id, params) = self.wait_initialize()?;
            let params = Self::readable_initialize_params(params);
            let raw_capabilities = params.get("capabilities").cloned().unwrap_or_default();
            match serde_json::from_value::<InitializeParams>(params) {
                Ok(initialize_params) => break (id, raw_capabilities, initialize_params),
                Err(e) => {
                    error!("Invalid parameters of initialize: {e}");
                    let response = lsp_server::Response::new_err(id, lsp_server::ErrorCode::InvalidParams as i32, format!("Invalid parameters of initialize: {e}"));
                    if self.connection.as_ref().unwrap().sender.send(response.into()).is_err() {
                        return Err(ServerError::Serialization(e));
                    }
                },
            }
        };
        info!("Starting connection initialization");

        {
            let mut sync_odoo = self.sync_odoo.lock().unwrap();
            sync_odoo.load_capabilities(&initialize_params.capabilities, &raw_capabilities);
        }
        if let Some(initialize_params) = initialize_params.process_id {
            self.client_process_id = initialize_params;
        }
        #[allow(deprecated)]
        if let Some(workspace_folders) = initialize_params.workspace_folders {
            let mut sync_odoo = self.sync_odoo.lock().unwrap();
            let file_mgr = &mut sync_odoo.file_mgr;
            for added in workspace_folders.iter() {
                file_mgr.add_workspace_folder(added.name.clone(), added.uri.clone());
            }
        } else if let Some( root_uri) = initialize_params.root_uri.as_ref() { //keep for backward compatibility
            let mut sync_odoo = self.sync_odoo.lock().unwrap();
            let file_mgr = &mut sync_odoo.file_mgr;
            file_mgr.add_workspace_folder(S!("_root"), root_uri.clone());
        }
        let mut initialize_data = InitializeResult {
            server_info: Some(ServerInfo {
                name: "Odoo Language Server".to_string(),
                version: Some(EXTENSION_VERSION.to_string())
            }),
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Options(TextDocumentSyncOptions {
                    change: Some(TextDocumentSyncKind::INCREMENTAL),
                    open_close: Some(true),
                    will_save: None,
                    will_save_wait_until: None,
                    save: Some(lsp_types::TextDocumentSyncSaveOptions::SaveOptions(SaveOptions{include_text: Some(false)})) //TODO could deactivate if set on 'afterDelay?
                })),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                declaration_provider: Some(lsp_types::DeclarationCapability::Options(
                    DeclarationOptions {
                        work_done_progress_options: WorkDoneProgressOptions {
                            work_done_progress: Some(false)
                        }
                    }
                )),
                definition_provider: Some(OneOf::Right(DefinitionOptions{
                    work_done_progress_options: WorkDoneProgressOptions{
                        work_done_progress: Some(false)
                    }
                })),
                completion_provider: Some(CompletionOptions {
                    // tsserver auto-import items only carry their `import … from "…";` edit
                    // after a `completionEntryDetails` round trip, issued on resolve.
                    resolve_provider: Some(true),
                    trigger_characters: Some(vec![S!("."), S!(","), S!("'"), S!("\""), S!("(")]),
                    ..CompletionOptions::default()
                }),
                references_provider: Some(OneOf::Right(ReferencesOptions {
                    work_done_progress_options: WorkDoneProgressOptions {
                        work_done_progress: Some(false)
                    },
                })),
                document_symbol_provider: Some(OneOf::Right(DocumentSymbolOptions{
                    label: Some(S!("Odoo")),
                    work_done_progress_options: WorkDoneProgressOptions{
                        work_done_progress: Some(false)
                    },
                })),
                workspace_symbol_provider: Some(OneOf::Right(WorkspaceSymbolOptions {
                    resolve_provider: Some(true),
                    work_done_progress_options: WorkDoneProgressOptions {
                        work_done_progress: Some(false)
                    },
                })),
                workspace: Some(WorkspaceServerCapabilities {
                    workspace_folders: Some(WorkspaceFoldersServerCapabilities {
                        supported: Some(true),
                        change_notifications: Some(OneOf::Left(true)),
                    }),
                    file_operations: Some(WorkspaceFileOperationsServerCapabilities {
                        did_create: Some(FileOperationRegistrationOptions {
                            filters: vec![FileOperationFilter {
                                scheme: Some(S!("file")),
                                pattern: FileOperationPattern {
                                    glob: S!("**"),
                                    matches: None,
                                    options: None,
                                },
                            }]
                        }),
                        did_rename: Some(FileOperationRegistrationOptions {
                            filters: vec![
                                FileOperationFilter {
                                    scheme: Some(S!("file")),
                                    pattern: FileOperationPattern {
                                        glob: S!("**"),
                                        matches: None,
                                        options: None,
                                    },
                                }
                            ]
                        }),
                        did_delete: Some(FileOperationRegistrationOptions {
                            filters: vec![
                                FileOperationFilter {
                                    scheme: Some(S!("file")),
                                    pattern: FileOperationPattern {
                                        glob: S!("**"),
                                        matches: None,
                                        options: None,
                                    },
                                }
                            ]
                        }),
                        will_rename: Some(FileOperationRegistrationOptions {
                            filters: vec![
                                FileOperationFilter {
                                    scheme: Some(S!("file")),
                                    pattern: FileOperationPattern { glob: S!("**/*.js"), matches: Some(lsp_types::FileOperationPatternKind::File), options: None },
                                },
                                FileOperationFilter {
                                    scheme: Some(S!("file")),
                                    pattern: FileOperationPattern { glob: S!("**/*.xml"), matches: Some(lsp_types::FileOperationPatternKind::File), options: None },
                                },
                                FileOperationFilter {
                                    scheme: Some(S!("file")),
                                    pattern: FileOperationPattern { glob: S!("**/*.csv"), matches: Some(lsp_types::FileOperationPatternKind::File), options: None },
                                },
                                FileOperationFilter {
                                    scheme: Some(S!("file")),
                                    pattern: FileOperationPattern { glob: S!("**"), matches: Some(lsp_types::FileOperationPatternKind::Folder), options: None },
                                },
                            ]
                        }),
                        ..WorkspaceFileOperationsServerCapabilities::default()
                    })
                }),
                semantic_tokens_provider: Some(lsp_types::SemanticTokensServerCapabilities::SemanticTokensOptions(
                    lsp_types::SemanticTokensOptions {
                        work_done_progress_options: WorkDoneProgressOptions { work_done_progress: Some(false) },
                        legend: SemanticTokensFeature::legend(),
                        range: Some(false),
                        full: Some(lsp_types::SemanticTokensFullOptions::Bool(true)),
                    }
                )),
                position_encoding: Some(
                    match self.sync_odoo.lock().unwrap().encoding {
                        PositionEncoding::Utf8 => lsp_types::PositionEncodingKind::UTF8,
                        PositionEncoding::Utf16 => lsp_types::PositionEncodingKind::UTF16,
                        PositionEncoding::Utf32 => lsp_types::PositionEncodingKind::UTF32,
                    }
                ),
                ..ServerCapabilities::default()
            }
        };

        {
            let sync_odoo = self.sync_odoo.lock().unwrap();
            crate::features::lsp_requests::capabilities(&mut initialize_data.capabilities, &sync_odoo.capabilities, sync_odoo.pull_diagnostics);
        }
        let mut initialize_value = serde_json::to_value(initialize_data).unwrap();
        crate::features::lsp_requests::extend_capabilities_json(&mut initialize_value);
        let connection = self.connection.as_ref().unwrap();
        let disconnected = || ServerError::ServerError("The client is disconnected".to_string());
        connection.sender.send(lsp_server::Response::new_ok(id, initialize_value).into()).map_err(|_| disconnected())?;
        loop {
            match connection.receiver.recv().map_err(|_| disconnected())? {
                Message::Notification(n) if n.method == "initialized" => break,
                message => self.answer_too_early(message)?,
            }
        }
        let _ = self.connection.as_ref().unwrap().sender.send(Message::Notification(lsp_server::Notification {
            method: OdooNotification::SetPid.as_str().to_string(),
            params: json!({
                "server_pid": std::process::id(),
            })
        }));
        info!("End of connection initalization.");
        self.generic_sender_to_main.send(ThreadMessage::LSPMessage(Message::Notification(lsp_server::Notification { method: S!("custom/server/register_capabilities"), params: serde_json::Value::Null }))).unwrap();
        self.generic_sender_to_main.send(ThreadMessage::LSPMessage(Message::Notification(lsp_server::Notification { method: S!("custom/server/init"), params: serde_json::Value::Null }))).unwrap();
        Ok(())
    }

    /// The answer of `workspace/applyEdit`: an error, or `applied: false`, is shown to the user
    fn take_orphan(&self, r: lsp_server::Response) {
        let refused = crate::threads::refusal_of(&r);
        if let Some(why) = refused && let Some(connection) = self.connection.as_ref() {
            let params = lsp_types::ShowMessageParams { typ: lsp_types::MessageType::WARNING, message: format!("The edit of the server was not applied: {why}") };
            let _ = connection.sender.send(Message::Notification(lsp_server::Notification {
                method: <lsp_types::notification::ShowMessage as lsp_types::notification::Notification>::METHOD.to_string(),
                params: serde_json::to_value(&params).unwrap_or_default(),
            }));
        }
    }

    fn wait_initialize(&self) -> Result<(RequestId, serde_json::Value), ServerError> {
        loop {
            let message = self.connection.as_ref().unwrap().receiver.recv()
                .map_err(|_| ServerError::ServerError("The client is disconnected".to_string()))?;
            match message {
                Message::Request(r) if r.method == "initialize" => return Ok((r.id, r.params)),
                message => self.answer_too_early(message)?,
            }
        }
    }

    /// A message before the end of the initialization: a request is refused, what is no request ignored.
    fn answer_too_early(&self, message: Message) -> Result<(), ServerError> {
        match message {
            Message::Request(r) => {
                let response = lsp_server::Response::new_err(r.id, lsp_server::ErrorCode::ServerNotInitialized as i32, format!("The server is not initialized: {}", r.method));
                let _ = self.connection.as_ref().unwrap().sender.send(response.into());
            },
            Message::Notification(n) if n.method == "exit" => return Err(ServerError::ServerError("Exit before the initialization".to_string())),
            Message::Notification(n) => warn!("Notification before the initialization, ignored: {}", n.method),
            Message::Response(r) => warn!("Response before the initialization, ignored: {}", r.id),
        }
        Ok(())
    }

    /// The parameters of `initialize` without those that do not matter and cannot be read.
    fn readable_initialize_params(mut params: serde_json::Value) -> serde_json::Value {
        let Some(object) = params.as_object_mut() else { return params };
        if object.get("trace").is_some_and(|trace| !matches!(trace.as_str(), Some("off" | "messages" | "verbose"))) {
            object.remove("trace");
        }
        if object.get("processId").is_some_and(|id| id.as_u64().is_none_or(|id| u32::try_from(id).is_err())) {
            object.insert("processId".to_string(), serde_json::Value::Null);
        }
        if object.get("capabilities").is_none_or(|capabilities| !capabilities.is_object()) {
            object.insert("capabilities".to_string(), json!({}));
        }
        // the parts of the capabilities that cannot be read are as if the client had not them
        if let Some(capabilities) = object.get_mut("capabilities").and_then(|capabilities| capabilities.as_object_mut()) {
            capabilities.retain(|name, value| {
                let part = json!({ name: value.clone() });
                let readable = serde_json::from_value::<lsp_types::ClientCapabilities>(part).is_ok();
                if !readable {
                    error!("Client capabilities that cannot be read, ignored: {name}");
                }
                readable
            });
        }
        params
    }

    fn shutdown_threads(&mut self, message: &str){
        self.terminate_rebuild_boolean.store(true, std::sync::atomic::Ordering::SeqCst);
        let shutdown_notification = Message::Notification(lsp_server::Notification{
            method: Shutdown::METHOD.to_string(),
            params: serde_json::Value::Null,
        });
        // Threads may already be dead during shutdown, so ignore send errors
        let _ = self.generic_sender_to_main.send(ThreadMessage::LSPMessage(shutdown_notification.clone()));
        if let Some(sender) = self.response_sender_to_main.take() {
            let _ = sender.send(shutdown_notification.clone());
            // `sender` is the last one: dropping it makes every later recv() in send_request fail
        }
        info!(message);
    }

    /// Drain pending respones and notifications from worker threads to the client.
    fn flush_pending_messages(receivers_w_to_s: &[Receiver<Message>], connection: &Connection) {
        for receiver in receivers_w_to_s.iter() {
            while let Ok(msg) = receiver.try_recv() {
                match msg {
                    Message::Response(r) => {
                        let _ = connection.sender.send(Message::Response(r));
                    },
                    Message::Notification(n) if n.method != Shutdown::METHOD => {
                            let _ = connection.sender.send(Message::Notification(n));
                        },
                    _ => {}, // Skip shutdown (not possible) and requests (should not happen / not useful at this stage)
                }
            }
        }
    }

    pub fn run(mut self, client_pid: Option<u32>) -> bool {
        let mut select = Select::new();
        let receiver_clone = self.connection.as_ref().unwrap().receiver.clone();
        select.recv(&receiver_clone);
        let receivers_w_to_s_clone = self.receivers_w_to_s.clone();
        for receiver in receivers_w_to_s_clone.iter() {
            select.recv(receiver);
        };
        let (stop_sender, stop_receiver) = crossbeam_channel::unbounded();
        let mut pid_thread = None;
        let pid = client_pid.unwrap_or(self.client_process_id);
        if pid != 0 {
            pid_thread = Some(self.spawn_pid_thread(pid, stop_receiver));
        }
        let mut wait_exit_notification = false;
        let mut exit_no_error_code = true;
        loop {
            let index = select.ready();
            let res = if index == 0 {
                self.connection.as_ref().unwrap().receiver.try_recv()
            } else {
                self.receivers_w_to_s.get(index-1).unwrap().try_recv()
            };

            // If the operation turns out not to be ready, retry.
            if let Err(e) = res {
                if e.is_empty() {
                    continue;
                }
                if e.is_disconnected() {
                    self.shutdown_threads("Channel disconnected. Exiting program.");
                    break;
                }
            }
            let msg = res.unwrap();

            if DEBUG_THREADS {
                let msg_info = match msg {
                    Message::Request(ref r) => format!("Request: {} - {}", r.method, r.id),
                    Message::Response(ref r) => format!("Response: {}", r.id),
                    Message::Notification(ref n) => format!("Notification: {}", n.method),
                };
                info!("Got message from index {}, : {:?}", index, msg_info);
            }

            if index == 0 { //comes from client
                // Save messages to crash buffer
                crash_buffer::push_message(msg.clone());
                if let Message::Request(r) = &msg {
                    if r.method == "shutdown" {
                        let resp = lsp_server::Response::new_ok(r.id.clone(), ());
                        let _ = self.connection.as_ref().unwrap().sender.send(resp.into());
                        wait_exit_notification = true;
                        continue;
                    } else if wait_exit_notification {
                        error!("Got Request after a shutdown request. Ignoring it.")
                    }
                } else if let Message::Notification(n) = &msg {
                    if n.method == "exit" {
                        if !wait_exit_notification {
                            warn!("Got exit notification without a previous shutdown request. Exiting anyway.");
                            exit_no_error_code = false;
                        }
                        self.shutdown_threads("Got a client exit notification. Exiting.");
                        break;
                    } else if n.method == Cancel::METHOD {
                        let Ok(cancel_params) = serde_json::from_value::<CancelParams>(n.params.clone()) else {
                            error!("Invalid parameters of the notification {}, ignored", n.method);
                            continue;
                        };
                        let req_id: RequestId = match cancel_params.id {
                            lsp_types::NumberOrString::Number(id) => id.into(),
                            lsp_types::NumberOrString::String(id) => id.into(),
                        };
                        self.running_request_ids.lock().unwrap().retain(|id| id != &req_id);
                        // a request that waits for the rebuilds sees it
                        self.interrupt_rebuild_boolean.store(true, std::sync::atomic::Ordering::SeqCst);
                        continue;
                    }
                }
                self.forward_message(msg);
            } else { // comes from threads
                match msg {
                    Message::Request(r) => {
                        // the id of a thread is unique and a number: it is kept, the answer comes back by it
                        self.sent_request_ids.insert(r.id.clone());
                        self.connection.as_ref().unwrap().sender.send(Message::Request(r)).unwrap();
                    },
                    Message::Notification(n) => {
                        if n.method == Shutdown::METHOD {
                            self.shutdown_threads("Server-initiated shutdown request. Exiting");
                            break;
                        }
                        self.connection.as_ref().unwrap().sender.send(Message::Notification(n)).unwrap();
                    },
                    Message::Response(r) => {
                        self.connection.as_ref().unwrap().sender.send(Message::Response(r)).unwrap();
                    }
                }
            }
        }
        drop(select);
        drop(receiver_clone);
        let hook = panic::take_hook(); //drop sender stored in panic
        drop(hook);
        let _ = stop_sender.send(());
        if let Some(pid_join_handle) = pid_thread {
            pid_join_handle.join().unwrap();
        }
        self.main_thread.join().unwrap();
        let _ = self.sender_to_delayed_process.send(DelayedProcessingMessage::EXIT);
        self.delayed_process_thread.join().unwrap();
        Server::flush_pending_messages(&self.receivers_w_to_s, self.connection.as_ref().unwrap());
        self.connection = None; //drop connection after flushing pending worker notifications
        exit_no_error_code
    }

    /* address a message to the right thread. */
    fn forward_message(&mut self, msg: Message) {
        match msg {
            Message::Request(r) => {
                self.running_request_ids.lock().unwrap().push(r.id.clone());
                match r.method.as_str() {
                    HoverRequest::METHOD | GotoDefinition::METHOD | GotoDeclaration::METHOD | References::METHOD | DocumentSymbolRequest::METHOD |
                    WorkspaceSymbolRequest::METHOD | WorkspaceSymbolResolve::METHOD | Completion::METHOD | ResolveCompletionItem::METHOD |
                    SemanticTokensFullRequest::METHOD => {
                        self.interrupt_rebuild_boolean.store(true, std::sync::atomic::Ordering::SeqCst);
                        if DEBUG_THREADS {
                            info!("Sending request to main thread : {} - {}", r.method, r.id);
                        }
                        self.generic_sender_to_main.send(ThreadMessage::LSPMessage(Message::Request(r))).unwrap();
                    },
                    method if crate::features::lsp_requests::METHODS.contains(&method) => {
                        self.interrupt_rebuild_boolean.store(true, std::sync::atomic::Ordering::SeqCst);
                        if DEBUG_THREADS {
                            info!("Sending request to main thread : {} - {}", r.method, r.id);
                        }
                        self.generic_sender_to_main.send(ThreadMessage::LSPMessage(Message::Request(r))).unwrap();
                    },
                    method => {
                        // An undeclared request (typeDefinition, selectionRange...) is answered, not a crash.
                        warn!("Not handled Request Id: {}", method);
                        self.running_request_ids.lock().unwrap().retain(|id| id != &r.id);
                        let resp = lsp_server::Response::new_err(r.id, lsp_server::ErrorCode::MethodNotFound as i32,
                            format!("Unhandled method {}", method));
                        let _ = self.connection.as_ref().unwrap().sender.send(resp.into());
                    }
                }
            },
            Message::Response(r) => {
                if !self.sent_request_ids.remove(&r.id) {
                    warn!("Response to no request, ignored: {}", r.id);
                    return;
                }
                // the answer to a request that nobody waits for is read here, by its id
                if crate::threads::is_orphan_id(&r.id) {
                    self.take_orphan(r);
                    return;
                }
                if DEBUG_THREADS {
                    info!("Sending response to main thread : {}", r.id);
                }
                match &self.response_sender_to_main {
                    Some(sender) => { let _ = sender.send(Message::Response(r)); },
                    None => warn!("Response after shutdown, ignored: {}", r.id),
                }
            },
            Message::Notification(n) => {
                match n.method.as_str() {
                    DidOpenTextDocument::METHOD | DidChangeConfiguration::METHOD | DidChangeWorkspaceFolders::METHOD |
                    DidChangeTextDocument::METHOD | DidCloseTextDocument::METHOD | DidSaveTextDocument::METHOD |
                    DidRenameFiles::METHOD | DidCreateFiles::METHOD | DidChangeWatchedFiles::METHOD | DidDeleteFiles::METHOD => {
                        if DEBUG_THREADS {
                            info!("Sending notification to main thread : {}", n.method);
                        }
                        self.interrupt_rebuild_boolean.store(true, std::sync::atomic::Ordering::SeqCst);
                        self.generic_sender_to_main.send(ThreadMessage::LSPMessage(Message::Notification(n))).unwrap();
                    }
                    method if method.starts_with("$/") => warn!("Not handled message id: {}", n.method),
                    method => error!("Not handled Notification Id: {}", method),
                }
            }
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn spawn_pid_thread(&self, pid: u32, stop_channel: Receiver<()>) -> JoinHandle<()> {
        use std::process::exit;
        info!("Got PID to watch: {}", pid);

        std::thread::spawn(move || {
            let pid = nix::unistd::Pid::from_raw(pid as i32);
            loop {
                if stop_channel.recv_timeout(std::time::Duration::from_millis(10)).is_ok() {
                    break;
                }

                match nix::sys::wait::waitpid(pid, Some(nix::sys::wait::WaitPidFlag::WNOHANG)) {
                    Ok(nix::sys::wait::WaitStatus::Exited(_, status)) => {
                        warn!("Process {} exited with status {} - killing extension in 10 secs", pid, status);
                        std::thread::sleep(std::time::Duration::from_secs(10));
                        exit(1);
                    }
                    Ok(nix::sys::wait::WaitStatus::Signaled(_, signal, _)) => {
                        warn!("Process {} was killed by signal {:?} - killing extension in 10 secs", pid, signal);
                        std::thread::sleep(std::time::Duration::from_secs(10));
                        exit(1);
                    }
                    Ok(nix::sys::wait::WaitStatus::StillAlive) => {
                        // Process is still running, continue waiting
                        std::thread::sleep(std::time::Duration::from_secs(1));
                    }
                    Ok(_) => {
                        // Other wait statuses can be ignored for this purpose
                    }
                    Err(err) => {
                        error!("Error waiting for process {}: {}", pid, err);
                        break;
                    }
                }
            }
        })
    }

    #[cfg(target_os = "windows")]
    fn spawn_pid_thread(&self, pid: u32, stop_channel: Receiver<()>) -> JoinHandle<()> {
        use std::process::exit;
        use winapi::um::processthreadsapi::OpenProcess;
        use winapi::um::winnt::PROCESS_QUERY_INFORMATION;
        use winapi::um::winbase::WAIT_OBJECT_0;
        use winapi::um::synchapi::WaitForSingleObject;
        use winapi::um::handleapi::CloseHandle;
        info!("Got PID to watch: {}", pid);

        std::thread::spawn(move || {
            unsafe {
                let process_handle = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
                if process_handle.is_null() {
                    error!("Failed to open process with PID: {}", pid);
                    return;
                }

                loop {
                    if stop_channel.recv_timeout(std::time::Duration::from_millis(10)).is_ok() {
                        break;
                    }
                    let wait_result = WaitForSingleObject(process_handle, 1000);

                    match wait_result {
                        WAIT_OBJECT_0 => {
                            info!("Process {} exited - killing extension in 10 secs", pid);
                            std::thread::sleep(std::time::Duration::from_secs(10));
                            CloseHandle(process_handle);
                            exit(1);
                        }
                        _ => {
                            // Process is still running, continue waiting
                            std::thread::sleep(std::time::Duration::from_secs(1));
                        }
                    }
                }
            }
        })
    }

    pub fn set_config_cli_args(&mut self, config_path: Option<String>, selected_config: Option<String>) {
        let mut sync_odoo = self.sync_odoo.lock().unwrap();
        info!("CLI selected config file: {:?}", config_path);
        info!("CLI selected config profile: {:?}", selected_config);
        sync_odoo.config_path = config_path;
        sync_odoo.selected_config = selected_config;
    }
}
