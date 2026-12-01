use std::env;

use lsp_types::NumberOrString;
use odoo_ls_server::{S, threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// A base class with several definitions (`if`/`else`, `try`/`except ImportError`): one runs, so the first is
/// taken as the base, without OLS01003. Its members are found: the wrong call is reported.
pub fn test_ols01003(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/ols01003.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let codes: Vec<(u32, NumberOrString)> = diagnostics.iter().filter_map(|d| d.code.clone().map(|c| (d.range.start.line, c))).collect();
    // with `if TYPE_CHECKING: ... else: ...`, the branch of the type checkers (first) is the base
    assert_eq!(codes, vec![(13, NumberOrString::String(S!("OLS01007"))), (29, NumberOrString::String(S!("OLS01007")))], "{diagnostics:?}");
}
