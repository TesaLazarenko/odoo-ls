use std::env;

use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

/// The value of an assignment is evaluated before the name is bound: in `d = Bar() if d is None else d`, the `d` on
/// the right is the parameter. The call after it is checked as after the same `if` (a union: OLS01009 at most).
pub fn test_self_assignment(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/self_assignment.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let codes = |line: u32| -> Vec<String> { diag_on_line(&diagnostics, line).iter().map(|d| format!("{:?}", d.code)).collect() };
    assert!(!codes(12).iter().any(|c| c.contains("OLS01007")), "{diagnostics:?}");
    assert_eq!(codes(12), codes(18), "{diagnostics:?}");
}
