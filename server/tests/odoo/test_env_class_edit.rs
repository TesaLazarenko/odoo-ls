//! `self.env` of a model is the `Environment` class, taken from where the Odoo of the version defines it (`odoo/api.py`
//! before 18.1, `odoo/orm/environments.py` from 18.1, where `odoo.api` only re-exports it). The file is edited in the
//! editor (in memory, the Odoo tree is never written): `self.env` is still the class, and it has the method that was added.
//! The hook of `BaseModel.env` and that of `Request.env` read the class the same way (`get_environment_class`).

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::tree::TreeStrSlice;
use odoo_ls_server::utils::PathSanitizer;

const MODEL: &str = "from odoo import fields, models


class Holder(models.Model):
    _name = 'ws_env.holder'
    _description = 'Holder'

    def use(self):
        env_now = self.env
        return self.env.ws_added_method()
";

/// `(line, character)` of `env_now` and of `ws_added_method` in `MODEL`
const ENV_NOW: (u32, u32) = (8, 8);
const ADDED: (u32, u32) = (9, 25);

fn open(session: &mut SessionInfo, path: &Path, text: &str) {
    Odoo::handle_did_open(session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path.sanitize()), language_id: S!("python"), version: 1, text: text.to_string() },
    });
    BuildScheduler::process_rebuilds(session, false);
}

fn change(session: &mut SessionInfo, path: &Path, version: i32, text: &str) {
    Odoo::handle_did_change(session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&path.sanitize()), version },
        content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.to_string() }],
    });
    BuildScheduler::process_rebuilds(session, false);
}

/// `(self.env is the Environment class, the hover of the method that the test adds to the class)`
fn observe(session: &mut SessionInfo, model: &Path, odoo_path: &str) -> (bool, String) {
    let tree: TreeStrSlice = if session.sync_odoo.version >= (18, 1) {
        (&["odoo", "orm", "environments"], &["Environment"])
    } else {
        (&["odoo", "api"], &["Environment"])
    };
    let classes = session.sync_odoo.get_symbol(odoo_path, tree, u32::MAX);
    assert_eq!(classes.len(), 1, "the `Environment` class is found");
    let path = model.sanitize();
    let file_info = session.file_mgr().get_file_info(&path).expect("the model is read");
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).expect("the model is loaded");
    let resolved = crate::common::get_resolved_symbols_at_position(session, file_symbol, file_info, ENV_NOW.0, ENV_NOW.1);
    let hover = crate::common::get_hover_markdown(session, file_symbol, file_info, ADDED.0, ADDED.1).unwrap_or_default();
    (resolved.contains(&classes[0]), hover)
}

#[test]
fn test_env_stays_the_environment_class_after_an_edit_of_its_file() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_env");
    fs::create_dir_all(&module).unwrap();
    for (file, content) in [("__manifest__.py", "{'name': 'ws_env', 'depends': ['base']}\n"), ("__init__.py", "from . import holder\n"), ("holder.py", MODEL)] {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let odoo_path = Path::new(&std::env::var("COMMUNITY_PATH").unwrap()).sanitize();
    let model = module.join("holder.py");
    open(&mut session, &model, MODEL);

    let (is_class, hover) = observe(&mut session, &model, &odoo_path);
    assert!(is_class, "at start: `self.env` is the Environment class");
    assert!(!hover.contains("ws_added_method"), "at start: the class has no such method: {hover:?}");

    // from 18.1 the class is in `odoo/orm/environments.py`, before it in `odoo/api.py`
    let file = if session.sync_odoo.version >= (18, 1) { "orm/environments.py" } else { "api.py" };
    let environments = Path::new(&odoo_path).join("odoo").join(file);
    let text = fs::read_to_string(&environments).unwrap();
    let header = text.lines().find(|line| line.starts_with("class Environment(")).expect("the class header");
    let with_method = text.replacen(header, &format!("{header}\n    def ws_added_method(self):\n        return 1\n"), 1);
    assert_ne!(text, with_method);
    open(&mut session, &environments, &text);
    for round in 0..2 {
        // with a method: `self.env` is the class and sees the method; and without it again
        change(&mut session, &environments, 2 + 2 * round, &with_method);
        let (is_class, hover) = observe(&mut session, &model, &odoo_path);
        assert!(is_class, "round {round}: after the edit `self.env` is still the Environment class (not Any)");
        assert!(hover.contains("ws_added_method"), "round {round}: `self.env` sees the method added to the class: {hover:?}");
        change(&mut session, &environments, 3 + 2 * round, &text);
        let (is_class, hover) = observe(&mut session, &model, &odoo_path);
        assert!(is_class, "round {round}: after the edit back `self.env` is still the Environment class");
        assert!(!hover.contains("ws_added_method"), "round {round}: the method is gone: {hover:?}");
    }
    Odoo::handle_did_close(&mut session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&environments.sanitize()) } });
    BuildScheduler::process_rebuilds(&mut session, false);
    let (is_class, hover) = observe(&mut session, &model, &odoo_path);
    assert!(is_class && !hover.contains("ws_added_method"), "closed: {is_class} {hover:?}");
}
