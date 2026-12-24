use std::path::PathBuf;

use odoo_ls_server::utils::PathSanitizer;

use super::common::{create_init_session, diag_on_line, get_diagnostics_for_path, setup_server};

/// OLS02001: on Odoo 18 the names of `werkzeug.urls` are those of the monkeypatch of Odoo, which the server applies
/// even when the installed werkzeug has none of them. From 19 the module is `_monkeypatches/werkzeug.py`.
#[test]
fn test_werkzeug_urls_monkeypatch() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    if session.sync_odoo.version >= (19, 0) {
        eprintln!("Skipping test_werkzeug_urls_monkeypatch: from 19.0 the module is _monkeypatches/werkzeug.py");
        return;
    }
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/addons/module_for_diagnostics/models/werkzeug_urls.py")
        .sanitize();
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let missing: Vec<_> = diag_on_line(&diagnostics, 3)
        .into_iter()
        .filter(|diag| matches!(&diag.code, Some(lsp_types::NumberOrString::String(code)) if code == "OLS02001"))
        .map(|diag| diag.message.clone())
        .collect();
    assert!(missing.is_empty(), "werkzeug.urls names reported missing: {missing:?}");
}
