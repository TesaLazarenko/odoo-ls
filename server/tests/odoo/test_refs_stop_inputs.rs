//! rc58-refs REVIEW S1: a stop (cancel / document change) inside `SyncOdoo::load_index_modules`
//! must not lose the input its callers took.
//!
//! `load_on_demand` takes `requested_modules` and `load_triggered_auto_install` takes
//! `modules_added_at_runtime` before calling `load_index_modules`. That function first resumes
//! the modules that a stopped request created and did not build (`pending_modules`); when the
//! request has stopped again it returns 0 at once. The taken input is then gone: a module that
//! was requested is never loaded, and an `auto_install` module that the loaded set triggers is
//! never loaded, so a rerun differs from an uninterrupted request (A11, X10, X15).
//!
//! Deterministic: the stop is the sticky `request_abort` (what `yield_point` sets on a cancel),
//! with `request_yield` set as `handle_references` does. No thread, no timing.
//!
//! Fixture: `lib/lib_a`, `lib/lib_bee` (models `lib.a`, `lib.bee`), `lib/lib_auto`
//! (`auto_install`, depends on `lib_bee`), `ws/ws_mod` (references nothing, so none of them is
//! loaded at the start).

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{RequestAbort, RequestYield, SyncOdoo};
use odoo_ls_server::constants::OYarn;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

fn module(root: &Path, name: &str, manifest: &str, model: &str) {
    let dir = root.join(name);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("__manifest__.py"), manifest).unwrap();
    fs::write(dir.join("__init__.py"), "from . import models\n").unwrap();
    fs::write(
        dir.join("models.py"),
        format!("from odoo import fields, models\n\n\nclass M(models.Model):\n    _name = '{model}'\n    _description = '{model}'\n\n    name = fields.Char()\n"),
    )
    .unwrap();
}

struct Fixture {
    _temp: TempDir,
    lib: PathBuf,
    ws: PathBuf,
}

fn fixture() -> Fixture {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    module(&lib, "lib_a", "{'name': 'lib_a', 'depends': ['base']}\n", "lib.a");
    module(&lib, "lib_bee", "{'name': 'lib_bee', 'depends': ['base']}\n", "lib.bee");
    module(&lib, "lib_auto", "{'name': 'lib_auto', 'depends': ['lib_bee'], 'auto_install': True}\n", "lib.auto");
    module(&ws, "ws_mod", "{'name': 'ws_mod', 'depends': ['base']}\n", "ws.model");
    Fixture { _temp: temp, lib, ws }
}

fn server(fx: &Fixture) -> (SyncOdoo, ConfigEntry) {
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [fx.lib.sanitize(), fx.ws.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!("dependencies"));
    let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    odoo.file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&fx.ws.sanitize()));
    (odoo, config)
}

fn loaded(session: &SessionInfo, name: &str) -> bool {
    let addons = session.sync_odoo.addons_namespace().expect("odoo/addons namespace should exist");
    SyncOdoo::is_module_loaded(session, addons, name)
}

/// A request that stops: `lib_bee` is created by `load_modules_mentioning` and left unbuilt in
/// `pending_modules`; the stop stays set (`request_abort` is sticky until the request ends).
fn stop_with_pending_module(session: &mut SessionInfo) {
    assert!(!loaded(session, "lib_bee") && !loaded(session, "lib_a") && !loaded(session, "lib_auto"), "nothing of lib is loaded at the start");
    session.sync_odoo.request_yield = Some(RequestYield::References);
    session.sync_odoo.request_abort = Some(RequestAbort::Cancelled);
    session.sync_odoo.modules_added_at_runtime = false;
    SyncOdoo::load_modules_mentioning(session, &[S!("lib.bee")], false, false, None);
    assert!(loaded(session, "lib_bee"), "lib_bee was created");
    assert!(!session.sync_odoo.pending_modules.is_empty(), "the stop left lib_bee unbuilt in pending_modules");
}

/// The end of the request, then the rebuilds of the next one run to the end.
fn rerun(session: &mut SessionInfo) {
    session.sync_odoo.request_yield = None;
    session.sync_odoo.request_abort = None;
    for _ in 0..5 {
        BuildScheduler::process_rebuilds(session, false);
    }
    assert!(session.sync_odoo.pending_modules.is_empty(), "the rerun builds what the stopped request left");
}

/// Control: an uninterrupted request loads the `auto_install` module that `lib_bee` triggers.
#[test]
fn test_refs_stop_inputs_s1_control_uninterrupted_loads_auto_install() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    session.sync_odoo.modules_added_at_runtime = false;
    session.sync_odoo.request_yield = Some(RequestYield::References);
    SyncOdoo::load_modules_mentioning(&mut session, &[S!("lib.bee")], false, false, None);
    session.sync_odoo.request_yield = None;
    for _ in 0..5 {
        BuildScheduler::process_rebuilds(&mut session, false);
    }
    assert!(loaded(&session, "lib_bee"));
    assert!(loaded(&session, "lib_auto"), "the auto_install module triggered by lib_bee is loaded");
    assert!(!loaded(&session, "lib_a"));
}

/// S1 (auto_install round): the flag `modules_added_at_runtime` that `load_triggered_auto_install`
/// takes is lost when the stop is hit in `load_index_modules`; the rerun never loads `lib_auto`.
#[test]
fn test_refs_stop_inputs_s1_stop_keeps_auto_install_round() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    stop_with_pending_module(&mut session);
    assert!(session.sync_odoo.modules_added_at_runtime, "creating lib_bee at runtime asks for an auto_install round");

    // the loop of `process_rebuilds_impl` calls it again after the stop
    SyncOdoo::load_triggered_auto_install(&mut session);
    assert!(!loaded(&session, "lib_auto"), "nothing is created while the request is stopped");

    rerun(&mut session);
    assert!(loaded(&session, "lib_bee"));
    assert!(loaded(&session, "lib_auto"), "the rerun equals an uninterrupted request: lib_auto is loaded (the round was not lost)");
}

/// S1 (requested module): `requested_modules` that `load_on_demand` takes is lost when the stop
/// is hit in `load_index_modules`; the module is never loaded and its waiter keeps "not found".
#[test]
fn test_refs_stop_inputs_s1_stop_keeps_requested_modules() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    stop_with_pending_module(&mut session);
    session.sync_odoo.requested_modules.insert(OYarn::from("lib_a"));

    SyncOdoo::load_on_demand(&mut session);
    assert!(!loaded(&session, "lib_a"), "nothing is created while the request is stopped");

    rerun(&mut session);
    assert!(loaded(&session, "lib_bee"));
    assert!(loaded(&session, "lib_a"), "the module requested during the stopped request is loaded by the rerun");
}
