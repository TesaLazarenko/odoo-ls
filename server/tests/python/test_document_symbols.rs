use std::env;

use lsp_types::{DocumentSymbol, DocumentSymbolResponse};
use odoo_ls_server::features::document_symbols::DocumentSymbolFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

fn names(symbols: &[DocumentSymbol]) -> Vec<String> {
    symbols.iter().map(|s| s.name.clone()).collect()
}

/// The outline of a function lists its parameters (positional-only ones too) and the variables of
/// its body, including those bound by `:=` in conditions and comprehensions and by `case` patterns;
/// a name bound in a lambda belongs to the lambda.
pub fn test_document_symbols_walrus_and_patterns(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/document_symbols.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let Some(DocumentSymbolResponse::Nested(symbols)) = DocumentSymbolFeature::get_symbols(&mut session, file_info) else {
        panic!("no document symbols");
    };
    assert_eq!(names(&symbols), ["re", "posonly", "Point", "Other", "branches"]);
    let function = names(symbols[1].children.as_ref().unwrap());
    assert_eq!(function, [
        "a", "b", "args", "c", "kwargs",
        "m", "n", "chunk", "y", "total", "adder",
        "first", "rest", "value", "others", "px", "px", "g", "text",
    ]);
    let branches = names(symbols[4].children.as_ref().unwrap());
    assert_eq!(branches, ["flag", "left", "right"], "a name of both branches is listed once");
}
