//! `textDocument/documentHighlight`: the occurrences, in the file, of what is under the cursor.

use lsp_types::{DocumentHighlight, DocumentHighlightKind, DocumentHighlightParams};

use crate::features::lsp_requests::opened_file;
use crate::features::references::ReferenceFeature;
use crate::threads::SessionInfo;

pub struct DocumentHighlightFeature;

impl DocumentHighlightFeature {
    /// The references of the symbol under the cursor that are in its file (only this file is
    /// searched).
    pub fn get(session: &mut SessionInfo, params: DocumentHighlightParams) -> Option<Vec<DocumentHighlight>> {
        let position = params.text_document_position_params.position;
        let file = opened_file(session, &params.text_document_position_params.text_document.uri)?;
        let locations = ReferenceFeature::get_references_in_file(session, file.symbol?, file.info, position.line, position.character)?;
        Some(locations.into_iter().map(|location| DocumentHighlight { range: location.range, kind: Some(DocumentHighlightKind::TEXT) }).collect())
    }
}
