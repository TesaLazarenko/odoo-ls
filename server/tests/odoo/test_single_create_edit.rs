//! Up to Odoo 18.0, a `create` decorated with `@api.model` or `@api.model_create_single` takes one dict:
//! its `vals` does not take the `list[ValuesType]` of `BaseModel.create`, and follows the edits of the
//! decorator.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{DidChangeTextDocumentParams, DidOpenTextDocumentParams, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use tracing::warn;

/// The model file with `decorator` (a whole line, or nothing) above `create`.
fn source(decorator: &str) -> String {
    format!(
        "from odoo import api, models\n\n\nclass Thing(models.Model):\n    _name = 'ws_s.thing'\n    _description = 'Thing'\n\n{decorator}    def create(self, vals):\n        return super().create(vals)\n"
    )
}

/// The hover of `vals` in the `return` of `create`.
fn hover_of_vals(session: &mut SessionInfo, file: &Path, text: &str) -> String {
    let path = file.sanitize();
    let file_info = session.file_mgr().get_file_info(&path).expect("the file is read");
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).expect("the file is loaded");
    let (line, content) = text.lines().enumerate().find(|(_, line)| line.contains("return super().create(vals)")).unwrap();
    let character = content.find("(vals)").unwrap() as u32 + 2;
    crate::common::get_hover_markdown(session, file_symbol, file_info, line as u32, character).unwrap_or_default()
}

#[test]
fn test_single_create_after_an_edit() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_s");
    fs::create_dir_all(&module).unwrap();
    let initial = source("    @api.model\n");
    for (file, content) in [
        ("__manifest__.py", S!("{'name': 'ws_s', 'depends': ['base']}\n")),
        ("__init__.py", S!("from . import thing\n")),
        ("thing.py", initial.clone()),
    ] {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    // 17 does not annotate `create`, from 19 `@api.model` makes it take the list
    if session.sync_odoo.version.major != 18 {
        warn!("Skipping test single_create_after_an_edit: only Odoo 18 annotates the list and makes a single create of `@api.model`.");
        return;
    }
    let thing = module.join("thing.py");
    let uri = FileMgr::pathname2uri(&thing.sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: initial.clone() },
    });

    let check = |session: &mut SessionInfo, text: &str, expected: &str| {
        let found = hover_of_vals(session, &thing, text);
        assert!(found.contains(expected), "{text}\nexpected `{expected}`, got {found:?}");
    };
    check(&mut session, &initial, "vals: Any");
    let cases = [
        (source(""), "vals: list["),
        (source("    @api.model_create_single\n"), "vals: Any"),
        (source("    @api.model_create_multi\n"), "vals: list["),
        (source("    @api.model\n"), "vals: Any"),
    ];
    for (version, (text, expected)) in cases.into_iter().enumerate() {
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version: version as i32 + 2 },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.clone() }],
        });
        check(&mut session, &text, expected);
    }
}
