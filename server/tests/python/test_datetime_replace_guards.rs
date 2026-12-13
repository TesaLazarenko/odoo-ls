//! Guards of the item-1 fix (`test_datetime_replace.rs`): a call that fits some definitions only keeps
//! OLS01009 when the receiver is not a `datetime`/`date` pair of subclasses. Green before and after the fix.
use lsp_types::{Diagnostic, NumberOrString};
use odoo_ls_server::utils::PathSanitizer;
use std::env;

fn code(diagnostic: &Diagnostic) -> String {
    match &diagnostic.code {
        Some(NumberOrString::String(c)) => c.clone(),
        other => format!("{other:?}"),
    }
}

/// Every line marked `# wrong` of the fixture has OLS01009.
#[test]
fn test_datetime_replace_guards_keep_ols01009() {
    let (mut odoo, config) = crate::common::setup_server(false);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/datetime_replace_guards.py").sanitize();
    crate::common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = crate::common::get_diagnostics_for_path(&mut session, &path);
    let text = std::fs::read_to_string(&path).unwrap();
    let mut checked = 0;
    for (index, line) in text.lines().enumerate().filter(|(_, line)| line.ends_with("# wrong")) {
        let codes = crate::common::diag_on_line(&diagnostics, index as u32).into_iter().map(code).collect::<Vec<_>>();
        assert!(codes.iter().any(|c| c == "OLS01009"), "line {}: OLS01009 expected for {:?}, got {codes:?}", index + 1, line.trim());
        checked += 1;
    }
    assert_eq!(checked, 2, "the two calls of the fixture");
}
