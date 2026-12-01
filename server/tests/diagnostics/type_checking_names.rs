use std::env;

use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// For the types, the code after `if TYPE_CHECKING:` (without `else`) follows its body: a name defined only there is
/// always defined (`Item | None` keeps `Item`), with `typing.TYPE_CHECKING` too.
pub fn test_type_checking_names(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/type_checking_names.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let doc_diags = get_diagnostics_test_comments(&mut session, &path);
    verify_diagnostics_against_doc(&diagnostics, &doc_diags);
}
