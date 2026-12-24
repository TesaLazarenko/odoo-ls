//! Two addons paths with a module of the same name: Odoo loads the first one in the order of
//! `odoo.addons.__path__` (the addons paths of the configuration, then the `addons` folder of
//! Odoo if they do not list it), and the later one is reported on its manifest.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{DidChangeWatchedFilesParams, FileChangeType, FileEvent, NumberOrString};
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::utils::PathSanitizer;

fn write_module(root: &Path, name: &str, model: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("__manifest__.py"), format!("{{'name': '{name}', 'depends': ['base']}}\n")).unwrap();
    fs::write(dir.join("__init__.py"), "from . import models\n").unwrap();
    fs::write(dir.join("models.py"), format!("from odoo import fields, models\n\n\nclass M(models.Model):\n    _name = '{model}'\n    _description = '{model}'\n\n    name = fields.Char()\n")).unwrap();
}

#[test]
fn test_shadowed_modules() {
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (first, second, ws) = (root.join("first"), root.join("second"), root.join("ws"));
        write_module(&first, "dup", "dup.first");
        write_module(&second, "dup", "dup.second");
        // a module of the name of one of Odoo's own: the configured path comes before Odoo's `addons`
        write_module(&first, "base_setup", "shadow.base_setup");
        // and `odoo/addons` (the package of `base`) comes before everything
        write_module(&first, "base", "shadow.base");
        fs::create_dir_all(ws.join("ws_mod")).unwrap();
        fs::write(ws.join("ws_mod").join("__manifest__.py"), "{'name': 'ws_mod', 'depends': ['dup', 'base_setup']}\n").unwrap();
        fs::write(ws.join("ws_mod").join("__init__.py"), "").unwrap();

        let (mut odoo, mut config) = crate::common::setup_server(true);
        // the `addons` folder of Odoo, which the other tests leave out (all of it is loaded with "all")
        odoo.load_odoo_addons = scope == "dependencies";
        config.set_string_list(ConfigKey::AddonsPaths, [first.sanitize(), second.sanitize(), ws.sanitize()]);
        config.set_str(ConfigKey::ModulesScope, S!(scope));
        {
            let file_mgr = &mut odoo.file_mgr;
            let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
            file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
            file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
            // the shadowed modules are reported in the workspace (outside it, only when open)
            file_mgr.add_workspace_folder(S!("first"), FileMgr::pathname2uri(&first.sanitize()));
            file_mgr.add_workspace_folder(S!("second"), FileMgr::pathname2uri(&second.sanitize()));
        }
        let mut session = crate::common::create_init_session_full(&mut odoo, config);
        let module_path = |session: &odoo_ls_server::threads::SessionInfo, name: &str| {
            let module = session.sync_odoo.modules.get(name).and_then(|m| m.upgrade(session.st())).unwrap_or_else(|| panic!("{name} is loaded ({scope})"));
            session.st()[module].path.clone()
        };
        assert_eq!(module_path(&session, "dup"), first.join("dup").sanitize(), "the first addons path wins ({scope})");
        assert_eq!(module_path(&session, "base_setup"), first.join("base_setup").sanitize(), "a configured path comes before the addons of Odoo ({scope})");
        let odoo_path = Path::new(&std::env::var("COMMUNITY_PATH").unwrap()).to_path_buf();
        assert_eq!(module_path(&session, "base"), odoo_path.join("odoo").join("addons").join("base").sanitize(), "odoo/addons comes first ({scope})");
        assert!(session.sync_odoo.model_mgr.get_model("dup.first").is_some_and(|m| m.has_symbols(session.st())));
        assert!(session.sync_odoo.model_mgr.get_model("dup.second").is_none_or(|m| !m.has_symbols(session.st())), "the shadowed module is not loaded ({scope})");

        let shadowed = second.join("dup").join("__manifest__.py").sanitize();
        let fake_base = first.join("base").join("__manifest__.py").sanitize();
        let community = odoo_path.join("addons").join("base_setup").join("__manifest__.py").sanitize();
        let published = crate::common::get_diagnostics_for_paths(&mut session, &[shadowed.clone(), community.clone(), fake_base.clone()]);
        let codes = |diagnostics: &[lsp_types::Diagnostic]| -> Vec<String> {
            diagnostics.iter().filter_map(|d| match &d.code {
                Some(NumberOrString::String(code)) => Some(code.clone()),
                _ => None,
            }).collect()
        };
        for manifest in [&shadowed, &fake_base] {
            assert_eq!(codes(published.get(manifest).map(Vec::as_slice).unwrap_or_default()), ["OLS04021"], "{manifest} is shadowed ({scope})");
        }
        if scope == "dependencies" {
            // Odoo's own module, outside the workspace: reported, but not published
            assert!(published.get(&community).is_none_or(Vec::is_empty), "outside the workspace ({scope})");
            let info = session.file_mgr().get_file_info(&community).expect("the manifest was read");
            let (_, diagnostics, _) = odoo_ls_server::core::file_mgr::FileInfo::lsp_diagnostics(&session, info).unwrap();
            assert_eq!(codes(&diagnostics), ["OLS04021"], "{community} is shadowed ({scope})");
        }
    }
}

/// `<odoo>/addons` that is a symlink and that the configuration lists too (resolved, as it resolves the addons paths):
/// the same folder, added once, no module of it shadows itself.
#[cfg(unix)]
#[test]
fn test_symlinked_odoo_addons_listed() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (community, addons) = (root.join("community"), root.join("addons"));
    write_module(&addons, "listed", "listed.model");
    fs::create_dir_all(&community).unwrap();
    let odoo_path = Path::new(&std::env::var("COMMUNITY_PATH").unwrap()).to_path_buf();
    std::os::unix::fs::symlink(odoo_path.join("odoo"), community.join("odoo")).unwrap();
    std::os::unix::fs::symlink(&addons, community.join("addons")).unwrap();

    let (mut odoo, mut config) = crate::common::setup_server(true);
    odoo.load_odoo_addons = true;
    config.set_str(ConfigKey::OdooPath, community.sanitize());
    config.set_string_list(ConfigKey::AddonsPaths, [addons.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!("dependencies"));
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("addons"), FileMgr::pathname2uri(&addons.sanitize()));
    }
    let mut session = crate::common::create_init_session_full(&mut odoo, config);

    assert!(session.sync_odoo.model_mgr.get_model("listed.model").is_some_and(|m| m.has_symbols(session.st())));
    let manifests = [addons.clone(), community.join("addons")]
        .map(|folder| folder.join("listed").join("__manifest__.py").sanitize());
    let published = crate::common::get_diagnostics_for_paths(&mut session, &manifests);
    let codes: Vec<_> = published.values().flatten().filter_map(|d| d.code.clone()).collect();
    assert_eq!(codes, vec![], "the module is not shadowed by itself");
    for manifest in &manifests {
        let reported = session
            .file_mgr()
            .get_file_info(manifest)
            .and_then(|info| odoo_ls_server::core::file_mgr::FileInfo::lsp_diagnostics(&session, info));
        assert!(reported.is_none_or(|(_, diagnostics, _)| diagnostics.is_empty()), "{manifest}");
    }
}

/// D2: the first of two modules of a name is deleted: the second one is loaded and is not reported as shadowed any more.
#[test]
fn test_shadowing_module_is_deleted() {
    // `needed`: a module of the workspace depends on `dup` (it asks for the module again by itself)
    for (scope, needed) in [("dependencies", true), ("all", true), ("all", false)] {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (first, second, ws) = (root.join("first"), root.join("second"), root.join("ws"));
    write_module(&first, "dup", "dup.first");
    write_module(&second, "dup", "dup.second");
    fs::create_dir_all(ws.join("ws_mod")).unwrap();
    fs::write(ws.join("ws_mod").join("__manifest__.py"), "{'name': 'ws_mod', 'depends': ['dup']}\n".replace("'dup'", if needed { "'dup'" } else { "'base'" })).unwrap();
    fs::write(ws.join("ws_mod").join("__init__.py"), "").unwrap();

    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [first.sanitize(), second.sanitize(), ws.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!(scope));
    odoo.load_odoo_addons = scope == "dependencies";
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
        file_mgr.add_workspace_folder(S!("first"), FileMgr::pathname2uri(&first.sanitize()));
        file_mgr.add_workspace_folder(S!("second"), FileMgr::pathname2uri(&second.sanitize()));
    }
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let shadowed = second.join("dup").join("__manifest__.py").sanitize();
    let codes = |session: &mut odoo_ls_server::threads::SessionInfo| -> Vec<String> {
        let published = crate::common::get_diagnostics_for_paths(session, std::slice::from_ref(&shadowed));
        published.get(&shadowed).map(Vec::as_slice).unwrap_or_default().iter().filter_map(|d| match &d.code {
            Some(NumberOrString::String(code)) => Some(code.clone()),
            _ => None,
        }).collect()
    };
    assert_eq!(codes(&mut session), ["OLS04021"], "shadowed at the start ({scope}, needed {needed})");
    assert!(session.sync_odoo.model_mgr.get_model("dup.second").is_none_or(|m| !m.has_symbols(session.st())));

    let manifest = first.join("dup");
    let uri = FileMgr::pathname2uri(&manifest.sanitize());
    fs::remove_dir_all(first.join("dup")).unwrap();
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri, typ: FileChangeType::DELETED }] });
    BuildScheduler::process_rebuilds(&mut session, false);

    let module = session.sync_odoo.modules.get("dup").and_then(|m| m.upgrade(session.st())).unwrap_or_else(|| panic!("the second `dup` is loaded ({scope}, needed {needed})"));
    assert_eq!(session.st()[module].path, second.join("dup").sanitize(), "the module of the second addons path takes the name ({scope}, needed {needed})");
    assert!(session.sync_odoo.model_mgr.get_model("dup.second").is_some_and(|m| m.has_symbols(session.st())), "its models are loaded ({scope}, needed {needed})");
    assert_eq!(codes(&mut session), Vec::<String>::new(), "no OLS04021 is left on its manifest ({scope}, needed {needed})");
    }
}

/// H1 (types-r10): the first of two modules of a name is deleted (the second one is loaded) and then restored: the first
/// one is loaded again, the second one is reported as shadowed, as at a start.
#[test]
fn test_shadowing_module_is_deleted_and_restored() {
    for (scope, needed) in [("dependencies", true), ("all", true), ("all", false)] {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (first, second, ws) = (root.join("first"), root.join("second"), root.join("ws"));
    write_module(&first, "dup", "dup.first");
    write_module(&second, "dup", "dup.second");
    fs::create_dir_all(ws.join("ws_mod")).unwrap();
    fs::write(ws.join("ws_mod").join("__manifest__.py"), format!("{{'name': 'ws_mod', 'depends': ['{}']}}\n", if needed { "dup" } else { "base" })).unwrap();
    fs::write(ws.join("ws_mod").join("__init__.py"), "").unwrap();

    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [first.sanitize(), second.sanitize(), ws.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!(scope));
    odoo.load_odoo_addons = scope == "dependencies";
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
        file_mgr.add_workspace_folder(S!("first"), FileMgr::pathname2uri(&first.sanitize()));
        file_mgr.add_workspace_folder(S!("second"), FileMgr::pathname2uri(&second.sanitize()));
    }
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let manifests = [first.join("dup").join("__manifest__.py").sanitize(), second.join("dup").join("__manifest__.py").sanitize()];
    let loaded_path = |session: &odoo_ls_server::threads::SessionInfo, step: &str| -> String {
        let module = session.sync_odoo.modules.get("dup").and_then(|m| m.upgrade(session.st())).unwrap_or_else(|| panic!("`dup` is loaded ({step}, {scope}, needed {needed})"));
        session.st()[module].path.clone()
    };
    let uri = FileMgr::pathname2uri(&first.join("dup").sanitize());
    fs::remove_dir_all(first.join("dup")).unwrap();
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: uri.clone(), typ: FileChangeType::DELETED }] });
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(loaded_path(&session, "deleted"), second.join("dup").sanitize(), "the second module is loaded while the first is gone ({scope}, needed {needed})");

    // restored (git checkout back): the first addons path is the first again
    write_module(&first, "dup", "dup.first");
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri, typ: FileChangeType::CREATED }] });
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(loaded_path(&session, "restored"), first.join("dup").sanitize(), "the first addons path wins again ({scope}, needed {needed})");
    assert!(session.sync_odoo.model_mgr.get_model("dup.first").is_some_and(|m| m.has_symbols(session.st())), "its models are loaded ({scope}, needed {needed})");
    assert!(session.sync_odoo.model_mgr.get_model("dup.second").is_none_or(|m| !m.has_symbols(session.st())), "the models of the shadowed module are not loaded ({scope}, needed {needed})");
    // one drain for both manifests: get_diagnostics_for_paths consumes every queued message
    let published = crate::common::get_diagnostics_for_paths(&mut session, &manifests);
    let codes_of = |manifest: &String| -> Vec<String> {
        published.get(manifest).map(Vec::as_slice).unwrap_or_default().iter().filter_map(|d| match &d.code {
            Some(NumberOrString::String(code)) => Some(code.clone()),
            _ => None,
        }).collect()
    };
    assert_eq!(codes_of(&manifests[0]), Vec::<String>::new(), "the restored manifest is not shadowed ({scope}, needed {needed})");
    assert_eq!(codes_of(&manifests[1]), ["OLS04021"], "the second manifest is shadowed ({scope}, needed {needed})");
    }
}

/// A session with `dup` in each of the addons paths `names` (in this order) and a workspace module that needs it.
fn session_with_dups<'a>(odoo: &'a mut odoo_ls_server::core::odoo::SyncOdoo, mut config: odoo_ls_server::core::config::ConfigEntry, root: &Path, names: &[&str]) -> odoo_ls_server::threads::SessionInfo<'a> {
    let ws = root.join("ws");
    let mut paths: Vec<String> = names.iter().map(|n| root.join(n).sanitize()).collect();
    paths.push(ws.sanitize());
    fs::create_dir_all(ws.join("ws_mod")).unwrap();
    fs::write(ws.join("ws_mod").join("__manifest__.py"), "{'name': 'ws_mod', 'depends': ['dup']}\n").unwrap();
    fs::write(ws.join("ws_mod").join("__init__.py"), "").unwrap();
    config.set_string_list(ConfigKey::AddonsPaths, paths);
    config.set_str(ConfigKey::ModulesScope, S!("all"));
    odoo.load_odoo_addons = false;
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
        for name in names {
            file_mgr.add_workspace_folder(S!(*name), FileMgr::pathname2uri(&root.join(name).sanitize()));
        }
    }
    crate::common::create_init_session_full(odoo, config)
}

/// R2-N5: three modules of a name, in `addons_a`, `addons_b`, `addons_c`. The first is deleted (the second is loaded)
/// and restored: the third is shadowed by `addons_a` now, not by `addons_b` as before.
#[test]
fn test_third_copy_names_the_restored_first() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for name in ["addons_a", "addons_b", "addons_c"] {
        write_module(&root.join(name), "dup", &format!("dup.{name}"));
    }
    let (mut odoo, config) = crate::common::setup_server(true);
    let mut session = session_with_dups(&mut odoo, config, &root, &["addons_a", "addons_b", "addons_c"]);
    let manifest_c = root.join("addons_c").join("dup").join("__manifest__.py").sanitize();
    let message_of = |session: &mut odoo_ls_server::threads::SessionInfo| -> Vec<String> {
        let published = crate::common::get_diagnostics_for_paths(session, std::slice::from_ref(&manifest_c));
        published.get(&manifest_c).map(Vec::as_slice).unwrap_or_default().iter()
            .filter(|d| matches!(&d.code, Some(NumberOrString::String(code)) if code == "OLS04021"))
            .map(|d| d.message.clone()).collect()
    };
    let at_start = message_of(&mut session);
    assert_eq!(at_start.len(), 1, "c is shadowed at the start: {at_start:?}");
    assert!(at_start[0].contains(&root.join("addons_a").sanitize()), "at the start the first is a: {at_start:?}");

    let uri = FileMgr::pathname2uri(&root.join("addons_a").join("dup").sanitize());
    fs::remove_dir_all(root.join("addons_a").join("dup")).unwrap();
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: uri.clone(), typ: FileChangeType::DELETED }] });
    BuildScheduler::process_rebuilds(&mut session, false);
    write_module(&root.join("addons_a"), "dup", "dup.addons_a");
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri, typ: FileChangeType::CREATED }] });
    BuildScheduler::process_rebuilds(&mut session, false);

    let restored = message_of(&mut session);
    assert_eq!(restored.len(), 1, "c is still shadowed after the restore: {restored:?}");
    assert!(restored[0].contains(&root.join("addons_a").sanitize()), "the first addons path is a again, the message must name it: {restored:?}");
    assert!(!restored[0].contains(&root.join("addons_b").sanitize()), "not b, which was first only while a was gone: {restored:?}");
}

/// R2-P1: the whole first addons directory is deleted (one DELETED event for the directory, not for the module):
/// the module of the second addons path is loaded.
#[test]
fn test_first_addons_directory_is_deleted() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    write_module(&root.join("first"), "dup", "dup.first");
    write_module(&root.join("second"), "dup", "dup.second");
    let (mut odoo, config) = crate::common::setup_server(true);
    let mut session = session_with_dups(&mut odoo, config, &root, &["first", "second"]);
    let loaded = |session: &odoo_ls_server::threads::SessionInfo| session.sync_odoo.modules.get("dup").and_then(|m| m.upgrade(session.st())).map(|m| session.st()[m].path.clone());
    assert_eq!(loaded(&session), Some(root.join("first").join("dup").sanitize()), "the first wins at the start");

    let uri = FileMgr::pathname2uri(&root.join("first").sanitize());
    fs::remove_dir_all(root.join("first")).unwrap();
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri, typ: FileChangeType::DELETED }] });
    BuildScheduler::process_rebuilds(&mut session, false);

    assert_eq!(loaded(&session), Some(root.join("second").join("dup").sanitize()), "the second `dup` is loaded");
    assert!(session.sync_odoo.model_mgr.get_model("dup.second").is_some_and(|m| m.has_symbols(session.st())), "its models are loaded");
}
