use std::path::{Path, PathBuf};

use lsp_types::NumberOrString;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::*;

/// Paths through a `Properties` field: one valid property name after the field; before 18.1
/// (`osv/expression.py`) only some operators. The operator line is checked on the version of
/// the sources: the suite runs on 18.0 and on later versions.
pub fn test_ols03030_properties_domain(mut session: SessionInfo) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/addons/module_for_diagnostics/models/properties_domain.py")
        .sanitize();
    SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).expect("file symbol");
    let content = std::fs::read_to_string(&path).unwrap();
    let operator_line = content.lines().position(|l| l.contains("'child_of'")).unwrap() as u32;
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let (on_operator, others): (Vec<_>, Vec<_>) = diagnostics.into_iter().partition(|d| d.range.start.line == operator_line);
    verify_diagnostics_against_doc(&others, &get_diagnostics_test_comments(&mut session, &path));
    let codes: Vec<_> = on_operator.iter().map(|d| match &d.code {
        Some(NumberOrString::String(c)) => c.clone(),
        other => format!("{other:?}"),
    }).collect();
    if session.sync_odoo.version < (18, 1) {
        assert_eq!(codes, ["OLS03030"], "child_of on a property is refused before 18.1");
    } else {
        assert!(codes.is_empty(), "no operator restriction from 18.1, got {codes:?}");
    }
}
