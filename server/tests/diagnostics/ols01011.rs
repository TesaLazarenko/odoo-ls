use std::env;

use odoo_ls_server::{threads::SessionInfo, utils::PathSanitizer};

use crate::common::*;

pub fn test_ols01011(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/ols01011.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let doc_diags = get_diagnostics_test_comments(&mut session, &path);
    verify_diagnostics_against_doc(&diagnostics, &doc_diags);
}

/// types-r10 D1: the callee has two candidates that both reject the call: one OLS01011 on the call, not one per
/// candidate (the comment check above does not count duplicates).
pub fn test_ols01011_two_candidates_give_one_diagnostic(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/ols01011.py").sanitize();
    prepare_custom_entry_point(&mut session, &path);
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let line = std::fs::read_to_string(&path).unwrap().lines().position(|l| l.starts_with("fn(1, x=2, y=3)")).unwrap() as u32;
    let found: Vec<String> = diag_on_line(&diagnostics, line).iter().map(|d| format!("{:?}: {}", d.code, d.message)).collect();
    let arity: Vec<&String> = found.iter().filter(|d| d.contains("OLS01011")).collect();
    assert_eq!(arity.len(), 1, "one OLS01011 expected on `fn(1, x=2, y=3)`, got {found:?}");
}
