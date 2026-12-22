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

/// Completion in a manifest: the keys, the modules of `depends`, the files of `data`, the bundles and the files of `assets`.
pub fn test_manifest_completion(mut session: SessionInfo) {
    use odoo_ls_server::features::completion_manifest::completion;
    let addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons");
    let mut complete = |module: &str, token: &str, after: &str| -> Vec<String> {
        let manifest = addons.join(module).join("__manifest__.py").sanitize();
        let _ = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&manifest));
        let file_info = session.file_mgr().get_file_info(&manifest).unwrap();
        // not opened in an editor, so a small AST cache may have evicted it
        odoo_ls_server::core::file_mgr::FileMgr::ensure_ast(&mut session, file_info);
        let text = std::fs::read_to_string(&manifest).unwrap();
        let (line, text_line) = text.lines().enumerate().find(|(_, line)| line.contains(token)).unwrap_or_else(|| panic!("no `{token}`"));
        let character = text_line.find(token).unwrap() + token.find(after).unwrap() + after.len();
        completion(&mut session, file_info, line as u32, character as u32)
            .map(|list| list.items.into_iter().map(|item| item.label).collect())
            .unwrap_or_default()
    };
    let keys = complete("module_1", "'sequence'", "'seq");
    assert_eq!(keys, ["sequence"]);
    // 'depends' : ["module_1"]
    let modules = complete("module_2", "[\"module_1\"]", "[\"mod");
    assert!(modules.contains(&"module_1".to_string()) && !modules.contains(&"module_2".to_string()), "{modules:?}");
    assert!(modules.iter().all(|name| name.starts_with("mod")), "{modules:?}");
    // 'data': ['records/test_records.xml', ...
    let files = complete("module_1", "'records/test_records.xml'", "'records/");
    assert!(files.contains(&"records/env_ref_probe.xml".to_string()), "{files:?}");
    let folders = complete("module_1", "'records/test_records.xml'", "'rec");
    assert_eq!(folders, ["records/"]);
    let bundles = complete("module_1", "'web.assets_backend'", "'web.assets_b");
    assert!(bundles.contains(&"web.assets_backend".to_string()) && bundles.contains(&"web.assets_backend_lazy".to_string()), "{bundles:?}");
    let assets = complete("module_1", "'module_1/static/src/scoped/shared.js'", "'module_1/static/src/");
    assert!(assets.contains(&"module_1/static/src/scoped/".to_string()) && assets.iter().all(|path| path.starts_with("module_1/static/src/")), "{assets:?}");
    // a value that names nothing, and a cursor outside of the strings
    assert!(complete("module_1", "'LGPL-3'", "'LG").is_empty());
}

/// `workspace/willRenameFiles` on a data file: the `data` entry of the manifest follows the file.
pub fn test_manifest_data_rename(mut session: SessionInfo) {
    use lsp_types::{FileRename, RenameFilesParams};
    use odoo_ls_server::core::file_mgr::FileMgr;
    use odoo_ls_server::features::js_rename::will_rename_files;
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_1/__manifest__.py").sanitize();
    let old = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_1/records/env_ref_probe.xml").sanitize();
    let new = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_1/records/env_ref_renamed.xml").sanitize();
    let edit = will_rename_files(&mut session, RenameFilesParams {
        files: vec![FileRename { old_uri: FileMgr::pathname2uri(&old).to_string(), new_uri: FileMgr::pathname2uri(&new).to_string() }],
    }).expect("an edit of the manifest");
    let changes = edit.changes.expect("changes");
    let edits = changes.get(&FileMgr::pathname2uri(&manifest)).expect("edits of the manifest");
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert_eq!(edits[0].new_text, "'records/env_ref_renamed.xml'");
    let manifest_text = std::fs::read_to_string(&manifest).unwrap();
    let old_text = "'records/env_ref_probe.xml'";
    let offset = manifest_text.find(old_text).unwrap();
    let line = manifest_text[..offset].matches('\n').count() as u32;
    assert_eq!(edits[0].range.start.line, line);
}
