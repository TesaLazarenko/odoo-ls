//! The LSP features on a file whose AST and text were evicted from the AST/text cache
//! (`ast_cache_size`): they are reloaded from disk, the results are the same as before the eviction.

use std::path::Path;

use lsp_types::{Location, PartialResultParams, Position, WorkDoneProgressParams, WorkspaceSymbolResponse};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::features::workspace_symbols::WorkspaceSymbolFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

fn addons_file(relative: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons").join(relative).sanitize()
}

/// Drop the AST and text of `path`, as the AST/text cache does for a file not open in the editor.
fn evict(session: &mut SessionInfo, path: &str) {
    let file_info = session.file_mgr().get_file_info(path).unwrap_or_else(|| panic!("no file info for {path}"));
    assert!(!session.file_mgr()[file_info].opened, "{path} must not be open: an open file is never evicted");
    session.file_mgr_mut()[file_info].evict_ast();
}

fn references(session: &mut SessionInfo, path: &str, position: Position) -> Vec<Location> {
    let params = lsp_types::ReferenceParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        context: lsp_types::ReferenceContext { include_declaration: true },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    };
    let mut locations = Odoo::handle_references(session, params)
        .expect("references request should not error")
        .expect("references expected");
    locations.sort_by_key(|l| (l.uri.to_string(), l.range.start.line, l.range.start.character));
    locations
}

/// Find References on a symbol that is not a model member, defined in another file that is not open
/// and whose text was evicted: the location of the definition needs that text.
pub fn test_references_to_symbol_of_evicted_file(mut session: SessionInfo) {
    let importer = addons_file("module_1/models/base_test_models.py");
    let constants = addons_file("module_1/constants/data/constants.py");
    // `CONSTANT_1` in `from odoo.addons.module_1.constants import CONSTANT_1, CONSTANT_2`
    let position = Position::new(1, 45);
    let expected = references(&mut session, &importer, position);
    assert!(
        expected.iter().any(|l| l.uri.as_str().ends_with("constants/data/constants.py") && l.range.start.line == 2),
        "the definition of CONSTANT_1 is expected among the references: {expected:?}"
    );

    evict(&mut session, &constants);
    assert_eq!(references(&mut session, &importer, position), expected);
}

/// Workspace symbols for a client without `resolveSupport`: the range of each symbol is computed at
/// once, from the text of its file, here evicted.
pub fn test_workspace_symbols_of_evicted_file(mut session: SessionInfo) {
    let file = addons_file("module_2/models/base_test_models.py");
    let symbols = |session: &mut SessionInfo| {
        let response = WorkspaceSymbolFeature::get_workspace_symbols(session, "Module2CustomModel".to_string())
            .expect("workspace/symbol request should not error");
        let Some(WorkspaceSymbolResponse::Nested(symbols)) = response else {
            panic!("Expected a nested workspace symbol response");
        };
        symbols.into_iter().filter(|s| s.name == "Module2CustomModel").map(|s| s.location).collect::<Vec<_>>()
    };
    let expected = symbols(&mut session);
    assert!(
        matches!(expected.as_slice(), [lsp_types::OneOf::Left(location)] if location.range.start.line == 12),
        "Module2CustomModel is expected once, with its range: {expected:?}"
    );

    evict(&mut session, &file);
    assert_eq!(symbols(&mut session), expected);
}
