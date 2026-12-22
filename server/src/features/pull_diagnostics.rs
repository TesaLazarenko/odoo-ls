//! `textDocument/diagnostic`: the diagnostics of a file the client has open, when the client
//! pulls them (`SyncOdoo::pull_diagnostics`). The other files keep receiving theirs by
//! `textDocument/publishDiagnostics`; the client is asked to pull again
//! (`workspace/diagnostic/refresh`) once a rebuild changed those of an open file.

use std::hash::{DefaultHasher, Hash, Hasher};

use lsp_types::{
    DocumentDiagnosticParams, DocumentDiagnosticReport, DocumentDiagnosticReportResult, FullDocumentDiagnosticReport,
    RelatedFullDocumentDiagnosticReport, RelatedUnchangedDocumentDiagnosticReport, UnchangedDocumentDiagnosticReport,
};

use crate::core::file_mgr::{FileInfo, FileMgr};
use crate::threads::SessionInfo;

pub struct PullDiagnosticsFeature;

impl PullDiagnosticsFeature {
    pub fn get(session: &mut SessionInfo, params: DocumentDiagnosticParams) -> Option<DocumentDiagnosticReportResult> {
        let path = FileMgr::uri2pathname(params.text_document.uri.as_str());
        let items = session.file_mgr().get_file_info(&path)
            .and_then(|key| FileInfo::client_diagnostics(session, key))
            .map(|(_, diagnostics, _)| diagnostics)
            .unwrap_or_default();
        let mut hasher = DefaultHasher::new();
        serde_json::to_string(&items).unwrap_or_default().hash(&mut hasher);
        let result_id = format!("{:x}", hasher.finish());
        let report = if params.previous_result_id.as_deref() == Some(result_id.as_str()) {
            DocumentDiagnosticReport::Unchanged(RelatedUnchangedDocumentDiagnosticReport {
                related_documents: None,
                unchanged_document_diagnostic_report: UnchangedDocumentDiagnosticReport { result_id },
            })
        } else {
            DocumentDiagnosticReport::Full(RelatedFullDocumentDiagnosticReport {
                related_documents: None,
                full_document_diagnostic_report: FullDocumentDiagnosticReport { result_id: Some(result_id), items },
            })
        };
        Some(DocumentDiagnosticReportResult::Report(report))
    }
}

#[cfg(test)]
mod tests {
    use crate::core::odoo::SyncOdoo;

    /// The capabilities as VS Code sends them: `workspace.diagnostics` (LSP 3.17), which
    /// `lsp_types` does not read.
    #[test]
    fn pulling_clients_are_recognized() {
        let raw = serde_json::json!({
            "textDocument": {"diagnostic": {"dynamicRegistration": true}},
            "workspace": {"diagnostics": {"refreshSupport": true}},
        });
        let capabilities: lsp_types::ClientCapabilities = serde_json::from_value(raw.clone()).unwrap();
        assert!(SyncOdoo::pulls_diagnostics(&capabilities, &raw));
        let no_refresh = serde_json::json!({"textDocument": {"diagnostic": {}}});
        let capabilities: lsp_types::ClientCapabilities = serde_json::from_value(no_refresh.clone()).unwrap();
        assert!(!SyncOdoo::pulls_diagnostics(&capabilities, &no_refresh), "without refresh, diagnostics are pushed");
        let push_only = serde_json::json!({"workspace": {"diagnostics": {"refreshSupport": true}}});
        let capabilities: lsp_types::ClientCapabilities = serde_json::from_value(push_only.clone()).unwrap();
        assert!(!SyncOdoo::pulls_diagnostics(&capabilities, &push_only));
    }
}
