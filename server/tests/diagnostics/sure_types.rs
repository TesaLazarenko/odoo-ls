use std::env;

use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// What is known only in part is unknown (a `yield`, `Self` in the type of an attribute, the parameter of a lambda, the
/// value of an enum member, a protocol), the targets of a comprehension are those its elements see, and the code after
/// a branch is reached from where it does not leave.
pub fn test_sure_types(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/sure_types.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let doc_diags = get_diagnostics_test_comments(&mut session, &path);
    verify_diagnostics_against_doc(&diagnostics, &doc_diags);
}
