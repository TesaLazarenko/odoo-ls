//! The LSP requests beyond hover, definition, completion, references and symbols: their
//! capabilities, the methods the server accepts, and their dispatch to the features.

use std::path::Path;

use lsp_server::ResponseError;
use lsp_types::request::{
    CallHierarchyIncomingCalls, CallHierarchyOutgoingCalls, CallHierarchyPrepare, GotoImplementation,
    TypeHierarchyPrepare, TypeHierarchySubtypes, TypeHierarchySupertypes,
    CodeActionRequest, CodeLensRequest, DocumentHighlightRequest, InlayHintRequest, SemanticTokensFullDeltaRequest,
    SemanticTokensRangeRequest, DocumentDiagnosticRequest, DocumentLinkRequest, Formatting, RangeFormatting, FoldingRangeRequest, PrepareRenameRequest, Rename, Request,
    SignatureHelpRequest, WillRenameFiles, ExecuteCommand,
};
use lsp_types::{
    CallHierarchyServerCapability, ImplementationProviderCapability,
    CodeActionKind, CodeLensOptions, InlayHintServerCapabilities, InlayHintOptions, CodeActionOptions, CodeActionProviderCapability, DocumentLinkOptions, FoldingRangeProviderCapability, OneOf, RenameOptions, ServerCapabilities, SignatureHelpOptions,
    WorkDoneProgressOptions,
};
use serde::Serialize;
use serde_json::Value;

use crate::core::dynamic_xml_ids::DynamicXmlIds;
use crate::core::file_mgr::{FileInfoKey, FileMgr};
use crate::core::odoo::{InitState, SyncOdoo};
use crate::core::symbols::symbol_keys::SourceFileKey;
use crate::threads::SessionInfo;

/// The methods handled by `dispatch`.
pub const METHODS: &[&str] = &[
    DocumentHighlightRequest::METHOD,
    FoldingRangeRequest::METHOD,
    DocumentLinkRequest::METHOD,
    SignatureHelpRequest::METHOD,
    PrepareRenameRequest::METHOD,
    Rename::METHOD,
    CodeActionRequest::METHOD,
    GotoImplementation::METHOD,
    TypeHierarchyPrepare::METHOD,
    TypeHierarchySupertypes::METHOD,
    TypeHierarchySubtypes::METHOD,
    CallHierarchyPrepare::METHOD,
    CallHierarchyIncomingCalls::METHOD,
    CallHierarchyOutgoingCalls::METHOD,
    InlayHintRequest::METHOD,
    CodeLensRequest::METHOD,
    SemanticTokensRangeRequest::METHOD,
    SemanticTokensFullDeltaRequest::METHOD,
    DocumentDiagnosticRequest::METHOD,
    Formatting::METHOD,
    RangeFormatting::METHOD,
    WillRenameFiles::METHOD,
    ExecuteCommand::METHOD,
];

/// Declares the capabilities of the requests of `METHODS`; pull diagnostics only for a client
/// that pulls them (`SyncOdoo::pull_diagnostics`), the others keep receiving them. Formatting
/// here only for a client that cannot register it for Python files alone
/// (`formatting_registrations`).
pub fn capabilities(capabilities: &mut ServerCapabilities, client: &lsp_types::ClientCapabilities, pull_diagnostics: bool) {
    let no_progress = WorkDoneProgressOptions { work_done_progress: Some(false) };
    capabilities.document_highlight_provider = Some(OneOf::Left(true));
    capabilities.folding_range_provider = Some(FoldingRangeProviderCapability::Simple(true));
    capabilities.document_link_provider = Some(DocumentLinkOptions { resolve_provider: Some(false), work_done_progress_options: no_progress });
    capabilities.signature_help_provider = Some(SignatureHelpOptions {
        trigger_characters: Some(vec!["(".to_string(), ",".to_string()]),
        retrigger_characters: Some(vec![",".to_string()]),
        work_done_progress_options: no_progress,
    });
    capabilities.rename_provider = Some(OneOf::Right(RenameOptions { prepare_provider: Some(true), work_done_progress_options: no_progress }));
    capabilities.code_action_provider = Some(CodeActionProviderCapability::Options(CodeActionOptions {
        code_action_kinds: Some(vec![CodeActionKind::QUICKFIX]),
        work_done_progress_options: no_progress,
        resolve_provider: Some(false),
    }));
    capabilities.execute_command_provider = Some(lsp_types::ExecuteCommandOptions { commands: vec![crate::features::js_add_component::COMMAND.to_string()], work_done_progress_options: no_progress });
    capabilities.implementation_provider = Some(ImplementationProviderCapability::Simple(true));
    capabilities.call_hierarchy_provider = Some(CallHierarchyServerCapability::Simple(true));
    capabilities.inlay_hint_provider = Some(OneOf::Right(InlayHintServerCapabilities::Options(InlayHintOptions { work_done_progress_options: no_progress, resolve_provider: Some(false) })));
    capabilities.code_lens_provider = Some(CodeLensOptions { resolve_provider: Some(false) });
    if let Some(lsp_types::SemanticTokensServerCapabilities::SemanticTokensOptions(options)) = capabilities.semantic_tokens_provider.as_mut() {
        options.range = Some(true);
        options.full = Some(lsp_types::SemanticTokensFullOptions::Delta { delta: Some(true) });
    }
    if !formatting_is_dynamic(client) {
        capabilities.document_formatting_provider = Some(OneOf::Left(true));
        capabilities.document_range_formatting_provider = Some(OneOf::Left(true));
    }
    if pull_diagnostics {
        capabilities.diagnostic_provider = Some(lsp_types::DiagnosticServerCapabilities::Options(lsp_types::DiagnosticOptions {
            identifier: Some(crate::constants::EXTENSION_NAME.to_string()),
            inter_file_dependencies: true,
            workspace_diagnostics: false,
            work_done_progress_options: no_progress,
        }));
    }
}

fn formatting_is_dynamic(client: &lsp_types::ClientCapabilities) -> bool {
    let text_document = client.text_document.as_ref();
    text_document.and_then(|t| t.formatting.as_ref()).and_then(|f| f.dynamic_registration) == Some(true)
        && text_document.and_then(|t| t.range_formatting.as_ref()).and_then(|f| f.dynamic_registration) == Some(true)
}

/// The formatting of Python files, for a client that registers capabilities dynamically: other
/// formatters keep the other files.
pub fn formatting_registrations(client: &lsp_types::ClientCapabilities) -> Vec<lsp_types::Registration> {
    if !formatting_is_dynamic(client) {
        return vec![];
    }
    let options = serde_json::json!({"documentSelector": [
        {"language": "python"},
        {"scheme": "file", "pattern": "**/*.{py,pyi}"},
    ]});
    [Formatting::METHOD, RangeFormatting::METHOD].into_iter().map(|method| lsp_types::Registration {
        id: method.to_string(),
        method: method.to_string(),
        register_options: Some(options.clone()),
    }).collect()
}

/// The capabilities `ServerCapabilities` has no field for (lsp-types 0.97), added to the JSON
/// of the initialize result: `typeHierarchyProvider`.
pub fn extend_capabilities_json(result: &mut Value) {
    if let Some(capabilities) = result.get_mut("capabilities").and_then(Value::as_object_mut) {
        capabilities.insert("typeHierarchyProvider".to_string(), Value::Bool(true));
    }
}

/// Whether the request needs the analysis up to date before it is answered.
pub fn needs_rebuild(method: &str) -> bool {
    !matches!(method, FoldingRangeRequest::METHOD | DocumentLinkRequest::METHOD | Formatting::METHOD | RangeFormatting::METHOD)
}

/// Answers a request of `METHODS`: `None` for another method.
pub fn dispatch(session: &mut SessionInfo, method: &str, params: Value) -> Option<(Option<Value>, Option<ResponseError>)> {
    fn answer<T: Serialize>(result: Option<T>) -> (Option<Value>, Option<ResponseError>) {
        (Some(result.map(|r| serde_json::json!(r)).unwrap_or(Value::Null)), None)
    }
    fn parse<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, Box<ResponseError>> {
        serde_json::from_value(params).map_err(|e| Box::new(ResponseError { code: -32602, message: e.to_string(), data: None }))
    }
    macro_rules! handle {
        ($request:ty, $handler:path) => {
            match parse::<<$request as Request>::Params>(params) {
                Ok(params) => answer($handler(session, params)),
                Err(error) => (None, Some(*error)),
            }
        };
    }
    Some(match method {
        DocumentHighlightRequest::METHOD => handle!(DocumentHighlightRequest, crate::features::document_highlight::DocumentHighlightFeature::get),
        FoldingRangeRequest::METHOD => handle!(FoldingRangeRequest, crate::features::folding_range::FoldingRangeFeature::get),
        DocumentLinkRequest::METHOD => handle!(DocumentLinkRequest, crate::features::document_link::DocumentLinkFeature::get),
        SignatureHelpRequest::METHOD => handle!(SignatureHelpRequest, crate::features::signature_help::SignatureHelpFeature::get),
        PrepareRenameRequest::METHOD => match parse::<<PrepareRenameRequest as Request>::Params>(params) {
            Ok(params) => match crate::features::js_rename::prepare(session, &params) {
                Some(found) => answer(found),
                None => answer(crate::features::rename::RenameFeature::prepare(session, params)),
            },
            Err(error) => (None, Some(*error)),
        },
        // a refused rename of the JS side is an error with a message, and no edit
        Rename::METHOD => match parse::<<Rename as Request>::Params>(params) {
            Ok(params) => match crate::features::js_rename::rename(session, &params) {
                Some(Ok(edit)) => answer(Some(edit)),
                Some(Err(message)) => (None, Some(ResponseError { code: -32803, message, data: None })),
                None => answer(crate::features::rename::RenameFeature::rename(session, params)),
            },
            Err(error) => (None, Some(*error)),
        },
        ExecuteCommand::METHOD => match parse::<<ExecuteCommand as Request>::Params>(params) {
            Ok(params) => match crate::features::js_add_component::execute(session, &params.command, &params.arguments) {
                Some(Ok(())) => answer(None::<Value>),
                Some(Err(message)) => (None, Some(ResponseError { code: -32803, message, data: None })),
                None => (None, Some(ResponseError { code: -32601, message: format!("unknown command {}", params.command), data: None })),
            },
            Err(error) => (None, Some(*error)),
        },
        CodeActionRequest::METHOD => handle!(CodeActionRequest, crate::features::code_action::CodeActionFeature::get),
        GotoImplementation::METHOD => handle!(GotoImplementation, crate::features::hierarchy::HierarchyFeature::implementation),
        TypeHierarchyPrepare::METHOD => handle!(TypeHierarchyPrepare, crate::features::hierarchy::HierarchyFeature::prepare_type_hierarchy),
        TypeHierarchySupertypes::METHOD => handle!(TypeHierarchySupertypes, crate::features::hierarchy::HierarchyFeature::supertypes),
        TypeHierarchySubtypes::METHOD => handle!(TypeHierarchySubtypes, crate::features::hierarchy::HierarchyFeature::subtypes),
        CallHierarchyPrepare::METHOD => handle!(CallHierarchyPrepare, crate::features::hierarchy::HierarchyFeature::prepare_call_hierarchy),
        CallHierarchyIncomingCalls::METHOD => handle!(CallHierarchyIncomingCalls, crate::features::hierarchy::HierarchyFeature::incoming_calls),
        CallHierarchyOutgoingCalls::METHOD => handle!(CallHierarchyOutgoingCalls, crate::features::hierarchy::HierarchyFeature::outgoing_calls),
        InlayHintRequest::METHOD => handle!(InlayHintRequest, crate::features::inlay_hints::InlayHintFeature::get),
        CodeLensRequest::METHOD => handle!(CodeLensRequest, crate::features::code_lens::CodeLensFeature::get),
        SemanticTokensRangeRequest::METHOD => handle!(SemanticTokensRangeRequest, crate::features::semantic_tokens_delta::SemanticTokensDeltaFeature::range),
        SemanticTokensFullDeltaRequest::METHOD => handle!(SemanticTokensFullDeltaRequest, crate::features::semantic_tokens_delta::SemanticTokensDeltaFeature::delta),
        DocumentDiagnosticRequest::METHOD => handle!(DocumentDiagnosticRequest, crate::features::pull_diagnostics::PullDiagnosticsFeature::get),
        Formatting::METHOD => handle!(Formatting, crate::features::formatting::FormattingFeature::document),
        RangeFormatting::METHOD => handle!(RangeFormatting, crate::features::formatting::FormattingFeature::range),
        WillRenameFiles::METHOD => handle!(WillRenameFiles, crate::features::js_rename::will_rename_files),
        _ => return None,
    })
}

/// A file the client has open, with its symbol (if analyzed) and its file info, its AST ready.
pub struct OpenedFile {
    pub path: String,
    pub symbol: Option<SourceFileKey>,
    pub info: FileInfoKey,
}

impl OpenedFile {
    /// Its symbol, or the module whose code loads it, when it is a data file of no manifest (`convert_file`).
    pub fn symbol_or_loader(&self, session: &SessionInfo) -> Option<SourceFileKey> {
        self.symbol.or_else(|| DynamicXmlIds::loader(session, &self.path))
    }
}

/// The file of `uri`, if the server knows it.
pub fn opened_file(session: &mut SessionInfo, uri: &lsp_types::Uri) -> Option<OpenedFile> {
    if session.sync_odoo.state_init == InitState::NOT_READY {
        return None;
    }
    let path = FileMgr::uri2pathname(uri.as_str());
    let symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path));
    let info = session.file_mgr().get_file_info(&path)?;
    FileMgr::ensure_ast(session, info);
    Some(OpenedFile { path, symbol, info })
}
