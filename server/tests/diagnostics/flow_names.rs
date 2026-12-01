use std::env;

use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// Names bound inside the flow: `(m := f()) is not None` on the left of a comparison declares `m`, and the name of
/// `except E as e` is an instance of `E` (of `A` or `B` for `except (A, B) as e`; unknown when `E` is not a class).
pub fn test_flow_names(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/flow_names.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let doc_diags = get_diagnostics_test_comments(&mut session, &path);
    verify_diagnostics_against_doc(&diagnostics, &doc_diags);
}
