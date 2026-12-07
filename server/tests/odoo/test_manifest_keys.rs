use std::env;
use std::path::Path;

use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::{PathSanitizer, ToFilePath};

use crate::common;

/// Go to definition on a key of a manifest: the field of `ir.module.module` Odoo copies the value into (`'name'` is
/// `shortdesc`), then the entry of `_DEFAULT_MANIFEST` (`'data': []`, the comment `#name, mandatory`, `# - name` from 19).
pub fn test_manifest_key_definitions(mut session: SessionInfo) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_1/__manifest__.py").sanitize();
    let Some(file_symbol) = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&manifest)) else {
        panic!("Failed to get the symbol of {manifest}");
    };
    let file_info = session.file_mgr().get_file_info(&manifest).unwrap();
    let lines: Vec<String> = std::fs::read_to_string(&manifest).unwrap().lines().map(str::to_string).collect();
    // the targets of a click inside the string `token` of the line that holds it, as the text of their lines
    let mut targets = |token: &str| -> Vec<(String, String)> {
        let line = lines.iter().position(|line| line.contains(token)).unwrap_or_else(|| panic!("no `{token}`"));
        let character = lines[line].find(token).unwrap() + 2;
        common::get_definition_locs(&mut session, file_symbol, file_info, line as u32, character as u32)
            .iter()
            .map(|link| {
                let path = link.target_uri.to_file_path().unwrap().sanitize();
                let text = std::fs::read_to_string(&path).unwrap();
                // from Odoo 19 the mandatory keys are a list in the comment: `# - name`
                let shown = text.lines().nth(link.target_selection_range.start.line as usize).unwrap_or("").trim().replacen("# - ", "#", 1);
                (path, shown)
            })
            .collect()
    };
    let mut failures = vec![];
    let cases: &[(&str, &[(&str, &str)])] = &[
        ("'name'", &[("ir_module.py", "shortdesc = fields.Char"), ("module.py", "#name")]),
        ("'depends'", &[("ir_module.py", "dependencies_id = fields.One2many"), ("module.py", "'depends': []")]),
        ("'version'", &[("ir_module.py", "latest_version = fields.Char"), ("module.py", "'version': '1.0'")]),
        ("'license'", &[("ir_module.py", "license = fields.Selection"), ("module.py", "#license")]),
        ("'data'", &[("module.py", "'data': []")]),
        ("'assets'", &[("module.py", "'assets': {}")]),
        ("'installable'", &[("module.py", "'installable': True")]),
    ];
    for (token, expected) in cases {
        let found = targets(token);
        let matches = found.len() == expected.len()
            && found.iter().zip(expected.iter()).all(|((path, shown), (file, text))| {
                path.ends_with(&format!("/{file}")) && shown.starts_with(text)
            });
        if !matches {
            failures.push(format!("{token}: expected {expected:?}, got {found:?}"));
        }
    }
    // a value is no key: the license string leads nowhere in Odoo's manifest code
    let found = targets("LGPL-3");
    if found.iter().any(|(path, _)| path.ends_with("/module.py") || path.ends_with("/ir_module.py")) {
        failures.push(format!("'LGPL-3' is a value, not a key: {found:?}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
