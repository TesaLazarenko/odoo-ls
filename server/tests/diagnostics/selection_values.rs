use std::path::PathBuf;

use odoo_ls_server::utils::PathSanitizer;

use crate::common::*;

/// OLS03035: a literal that is none of the values of a selection field, compared with it, given to it or searched. The
/// comments of `selection_values.py` are the expected diagnostics.
#[test]
fn test_selection_values() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/addons/module_for_diagnostics/models/selection_values.py")
        .sanitize();
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let expected = get_diagnostics_test_comments(&mut session, &path);
    verify_diagnostics_against_doc(&diagnostics, &expected);
}
