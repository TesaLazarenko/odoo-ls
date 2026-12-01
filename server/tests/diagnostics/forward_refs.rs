use std::env;

use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// A string in an annotation is a forward reference (PEP 484): the type it names (also a class defined below, in
/// type arguments, `Optional[...]`, `"X" | None` and `Callable[..., "X"]`), never the type `str`. A string that does
/// not parse or names nothing is unknown, without diagnostics.
pub fn test_forward_refs(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/forward_refs.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let doc_diags = get_diagnostics_test_comments(&mut session, &path);
    verify_diagnostics_against_doc(&diagnostics, &doc_diags);
}
