use std::env;

use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// `a or b` and `a and b` are one of their operands: the union of their types, each operand seeing the narrowing of
/// the operands before it.
pub fn test_bool_ops(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/bool_ops.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let doc_diags = get_diagnostics_test_comments(&mut session, &path);
    verify_diagnostics_against_doc(&diagnostics, &doc_diags);
}
