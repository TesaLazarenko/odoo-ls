//! K2 of docs/work/rc57-next/REVIEW.md: the completion item of an imported class shows the class name, as hover does
//! (`from collections import OrderedDict`), while a variable that holds a class may show `type[X]` (C2), as hover does.
//! Untitled buffers: the tests do not need an Odoo install.

use lsp_types::{CompletionItem, CompletionResponse};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;

use crate::common;

const URI: &str = "untitled:completion-class-objects";
// line 0 imports, line 1-2 define a class, line 3 holds it in a variable, lines 4-5 are the completion sites
const TEXT: &str = "from collections import OrderedDict\n\n\nclass Item:\n    pass\n\n\nkind = Item\nOrdered\nkin\n";

fn items_at(session: &mut SessionInfo, line: u32, character: u32) -> Vec<CompletionItem> {
    Odoo::handle_did_open(session, lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem {
            uri: FileMgr::pathname2uri(URI),
            language_id: "python".to_string(),
            version: 1,
            text: TEXT.to_string(),
        },
    });
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, std::path::Path::new(URI)).expect("untitled file symbol");
    let file_info = session.file_mgr().get_file_info(URI).unwrap();
    match CompletionFeature::autocomplete(session, file_symbol, file_info, None, line, character) {
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
        None => vec![],
    }
}

fn item<'a>(items: &'a [CompletionItem], label: &str) -> &'a CompletionItem {
    items.iter().find(|i| i.label == label).unwrap_or_else(|| panic!("`{label}` expected, got {:?}", items.iter().map(|i| &i.label).collect::<Vec<_>>()))
}

fn hover_line(session: &mut SessionInfo, line: u32, character: u32) -> String {
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, std::path::Path::new(URI)).unwrap();
    let file_info = session.file_mgr().get_file_info(URI).unwrap();
    let markdown = common::get_hover_markdown(session, file_symbol, file_info, line, character).unwrap_or_default();
    markdown.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string()
}

/// M2: the imported class shows its name in completion (label details and detail), like hover on the import.
pub fn test_completion_of_imported_class_shows_the_class_name(mut session: SessionInfo) {
    let items = items_at(&mut session, 8, 7);
    let ordered = item(&items, "OrderedDict");
    let description = ordered.label_details.as_ref().and_then(|d| d.description.as_deref()).unwrap_or_default();
    assert!(!description.contains("type["), "label details of an imported class: `{description}`");
    assert!(description.contains("OrderedDict"), "label details of an imported class: `{description}`");
    let detail = ordered.detail.as_deref().unwrap_or_default();
    assert!(!detail.contains("type["), "detail of an imported class: `{detail}`");
    // the hover on the import line, for reference: the class name without `type[`
    let hover = hover_line(&mut session, 0, 26);
    assert!(!hover.contains("type["), "hover on the import: `{hover}`");
}

/// Guard: a variable that holds a class shows `type[Item]` in completion exactly as hover shows it.
pub fn test_completion_of_variable_holding_a_class_follows_hover(mut session: SessionInfo) {
    let items = items_at(&mut session, 9, 3);
    let kind = item(&items, "kind");
    let hover = hover_line(&mut session, 7, 1);
    assert!(hover.contains("type[Item]"), "hover on the variable: `{hover}`");
    let description = kind.label_details.as_ref().and_then(|d| d.description.as_deref()).unwrap_or_default();
    assert_eq!(description, "type[Item]", "label details of the variable");
    assert_eq!(kind.detail.as_deref(), Some("type[Item]"), "detail of the variable");
}
