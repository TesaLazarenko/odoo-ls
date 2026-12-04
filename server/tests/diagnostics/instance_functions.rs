use std::env;

use lsp_types::NumberOrString;
use odoo_ls_server::{S, threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// A plain function stored on an instance (`self.f = _plain`, `obj.f = lambda: 0`) is not bound when called: Python
/// keeps it in the `__dict__` of the instance. A function of the class, or a bound method stored, still is.
pub fn test_instance_functions(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/instance_functions.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let codes: Vec<(u32, NumberOrString)> = diagnostics.iter().filter_map(|d| d.code.clone().map(|c| (d.range.start.line, c))).collect();
    assert_eq!(codes, vec![(26, NumberOrString::String(S!("OLS01007"))), (27, NumberOrString::String(S!("OLS01007"))), (59, NumberOrString::String(S!("OLS01007")))], "{diagnostics:?}");
}
