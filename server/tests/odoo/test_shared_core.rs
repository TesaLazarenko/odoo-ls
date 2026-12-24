//! A server started from a copy of the core of another one (`CoreSource::Copy`) is the server that loads Odoo itself: the
//! tests of one process load it once and rely on this. The modes are asked for explicitly, so these tests check the copy
//! also where `OLS_TEST_SHARED_CORE` is not set.

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_server::Message;
use lsp_types::notification::{LogMessage, Notification};
use lsp_types::{DidChangeTextDocumentParams, DidOpenTextDocumentParams, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::core::symbols::symbol_keys::SymbolKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::{CoreMode, create_init_session_in, setup_server};

const MODES: [CoreMode; 2] = [CoreMode::Full, CoreMode::Copy];

/// What the server has sent, but the log
fn messages(session: &SessionInfo) -> Vec<String> {
    std::iter::from_fn(|| session._consume_message())
        .filter(|message| !matches!(message, Message::Notification(n) if n.method == LogMessage::METHOD))
        .map(|message| serde_json::to_string(&message).unwrap())
        .collect()
}

fn modules(session: &SessionInfo) -> Vec<String> {
    let mut names: Vec<String> = session.sync_odoo.modules.keys().map(|name| name.to_string()).collect();
    names.sort();
    names
}

/// Every model with the classes that declare it and the names in them, its fields among them
fn models(session: &SessionInfo) -> Vec<String> {
    let st = session.st();
    let mut found: Vec<String> = vec![];
    for (name, &model) in session.sync_odoo.model_mgr.iter_models() {
        for class in session.sync_odoo.model_mgr[model].get_python_symbols(st) {
            let mut members: Vec<String> = st.iter_symbols(SymbolKey::Class(class)).map(|(name, _)| name.to_string()).collect();
            members.sort();
            found.push(format!("{name} {}: {}", st[class].name, members.join(" ")));
        }
    }
    found.sort();
    found
}

fn open(session: &mut SessionInfo, path: &Path) -> String {
    let text = fs::read_to_string(path).unwrap();
    Odoo::handle_did_open(session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path.sanitize()), language_id: S!("python"), version: 1, text: text.clone() },
    });
    BuildScheduler::process_rebuilds(session, false);
    text
}

fn change(session: &mut SessionInfo, path: &Path, version: i32, text: String) {
    Odoo::handle_did_change(session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&path.sanitize()), version },
        content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text }],
    });
    BuildScheduler::process_rebuilds(session, false);
}

fn reports(session: &SessionInfo, path: &Path) -> Vec<String> {
    let path = path.sanitize();
    let info = session.file_mgr().get_file_info(&path).unwrap_or_else(|| panic!("{path} was read"));
    let (_, diagnostics, _) = FileInfo::lsp_diagnostics(session, info).unwrap();
    diagnostics.iter().map(|d| serde_json::to_string(d).unwrap()).collect()
}

fn test_addons() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons")
}

fn partner_file() -> PathBuf {
    Path::new(&std::env::var("COMMUNITY_PATH").unwrap()).join("odoo/addons/base/models/res_partner.py")
}

/// The lists are compared by their first difference: they are long.
#[track_caller]
fn assert_same(what: &str, full: &[String], copy: &[String]) {
    assert!(!full.is_empty(), "{what}: nothing to compare");
    if let Some(i) = (0..full.len().max(copy.len())).find(|&i| full.get(i) != copy.get(i)) {
        panic!("{what}: {} in the full load, {} in the copy; first difference at {i}:\n  full: {:?}\n  copy: {:?}", full.len(), copy.len(), full.get(i), copy.get(i));
    }
}

#[test]
fn test_shared_core_start_is_the_full_start() {
    let [full, copy] = MODES.map(|mode| {
        let (mut odoo, config) = setup_server(true);
        let session = create_init_session_in(mode, &mut odoo, config);
        (messages(&session), modules(&session), models(&session))
    });
    assert_same("messages", &full.0, &copy.0);
    assert_same("modules", &full.1, &copy.1);
    assert_same("models", &full.2, &copy.2);
}

/// The reports of a fixture and of a file of the core, opened and edited (in the editor only)
#[test]
fn test_shared_core_reports_after_edits_are_those_of_the_full_load() {
    let fixture = test_addons().join("module_for_diagnostics/models/bike_parts_wheel.py");
    let [full, copy] = MODES.map(|mode| {
        let (mut odoo, config) = setup_server(true);
        let mut session = create_init_session_in(mode, &mut odoo, config);
        messages(&session);
        let mut seen = vec![];
        for path in [&fixture, &partner_file()] {
            let text = open(&mut session, path);
            seen.extend(reports(&session, path));
            change(&mut session, path, 2, format!("import missing_shared_core\n{text}\n\nmissing_name_shared_core.call()\n"));
            let edited = reports(&session, path);
            assert!(edited.iter().any(|r| r.contains("missing_shared_core")), "{mode:?}: the edit of {} is reported: {edited:?}", path.display());
            seen.extend(edited);
            change(&mut session, path, 3, text);
            seen.extend(reports(&session, path));
        }
        seen.extend(messages(&session));
        seen
    });
    assert_same("reports", &full, &copy);
}

/// A field added to `res.partner` in one copy is not in another one, started before or after.
#[test]
fn test_shared_core_copies_do_not_see_the_edits_of_each_other() {
    fn has_field(session: &SessionInfo) -> bool {
        models(session).iter().any(|model| model.starts_with("res.partner ") && model.contains("shared_core_probe"))
    }
    let servers = || {
        let (mut odoo, config) = setup_server(true);
        odoo.reference_index = true;
        (odoo, config)
    };
    let ((mut one, one_config), (mut two, two_config), (mut three, three_config)) = (servers(), servers(), servers());
    let before = create_init_session_in(CoreMode::Copy, &mut one, one_config);
    let mut edited = create_init_session_in(CoreMode::Copy, &mut two, two_config);
    let path = partner_file();
    let text = open(&mut edited, &path);
    let anchor = text.lines().find(|line| line.starts_with("    _inherit = ") || line.starts_with("    _description = \"Contact\"") || line.starts_with("    _description = 'Contact'")).expect("the class of res.partner").to_string();
    change(&mut edited, &path, 2, text.replacen(&anchor, &format!("{anchor}\n    shared_core_probe = fields.Char()"), 1));
    assert!(has_field(&edited), "the edit is applied where it is made");
    let after = create_init_session_in(CoreMode::Copy, &mut three, three_config);
    assert!(!has_field(&before) && !has_field(&after), "the edit of one copy is seen in another");
}

/// The workspace of a copy is that of its own test, not that of the server the core was loaded by.
#[test]
fn test_shared_core_copy_has_its_own_workspace() {
    let (mut odoo, config) = setup_server(true);
    let expected = odoo.file_mgr.get_processed_workspace_folders();
    let session = create_init_session_in(CoreMode::Copy, &mut odoo, config);
    assert_eq!(session.file_mgr().get_processed_workspace_folders(), expected);
}

/// The core was loaded with `load_odoo_addons = false`, no addons and `modules_scope = "all"`; this server wants others.
#[test]
fn test_shared_core_copy_has_its_own_settings() {
    fn server(ws: &Path) -> (SyncOdoo, ConfigEntry) {
        let (mut odoo, mut config) = setup_server(true);
        odoo.load_odoo_addons = true;
        config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
        config.set_str(ConfigKey::ModulesScope, S!("dependencies"));
        odoo.file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons().sanitize()));
        odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
        (odoo, config)
    }
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    fs::create_dir_all(ws.join("ws_mod")).unwrap();
    fs::write(ws.join("ws_mod/__manifest__.py"), "{'name': 'ws_mod', 'depends': ['uom']}\n").unwrap();
    fs::write(ws.join("ws_mod/__init__.py"), "").unwrap();
    let [full, copy] = MODES.map(|mode| {
        let (mut odoo, config) = server(&ws);
        let session = create_init_session_in(mode, &mut odoo, config);
        assert!(session.sync_odoo.load_odoo_addons && session.sync_odoo.config.load_only_dependencies(), "{mode:?}");
        assert_eq!(session.sync_odoo.config.addons_paths(), [ws.sanitize()], "{mode:?}");
        modules(&session)
    });
    assert!(full.iter().any(|name| name == "uom"), "a module of the addons of Odoo is loaded: {full:?}");
    assert_same("modules", &full, &copy);
}
