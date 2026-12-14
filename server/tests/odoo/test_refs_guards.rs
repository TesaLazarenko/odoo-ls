//! rc58-refs guard tests (characterization) for three fixes that landed without a test of their own.
//!
//! 1. `PreParser::drop` sets a shared stop flag that the workers read between two files, so that
//!    dropping the pre-parser does not wait for a whole module to be parsed.
//! 2. `SyncOdoo::yield_point` aborts the running request (`RequestAbort::Cancelled`) when
//!    `terminate_rebuild` is set (the server exits). The `Shutdown` notification waiting in the
//!    `MessageInbox` is covered by the stdio test `test_refs_yield_shutdown_stops_a_running_references_request`
//!    (the inbox cannot be built outside the server).
//! 3. The background rebuild (`process_rebuilds`) that is interrupted inside `build_pending_modules`
//!    (`interrupt_rebuild`: a request waits) clears the flag, requests a delayed rebuild and returns;
//!    the pending modules stay and are built by the next rebuild.
//!
//! In-process, deterministic: no timing thresholds. Fixture: workspace modules `ws/pp_first`,
//! `ws/pp_big` (the latter gets many python files after the server loaded it, and a first data
//! file that tells the test that the worker is inside the module), `lib/lib_bee` (not loaded at
//! the start, as in `test_refs_stop_inputs`).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use assert_fs::TempDir;
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{RequestAbort, RequestYield, SyncOdoo, Yield};
use odoo_ls_server::core::pre_parser::PreParser;
use odoo_ls_server::core::symbols::symbol_keys::{ModuleKey, SymbolKey};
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
    for (name, model) in [("lib_a", "lib.a"), ("lib_bee", "lib.bee"), ("lib_c", "lib.c"), ("lib_d", "lib.d")] {
        module(&lib, name, &format!("{{'name': '{name}', 'depends': ['base']}}\n"), model);
    }
    module(&ws, "pp_first", "{'name': 'pp_first', 'depends': ['base']}\n", "pp.first");
    module(&ws, "pp_big", "{'name': 'pp_big', 'depends': ['base'], 'data': ['data/first.xml']}\n", "pp.big");
    fs::create_dir_all(ws.join("pp_big").join("data")).unwrap();
    fs::write(ws.join("pp_big").join("data").join("first.xml"), "<odoo/>\n").unwrap();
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

fn module_key(session: &SessionInfo, name: &str) -> ModuleKey {
    let addons = session.sync_odoo.addons_namespace().expect("odoo/addons namespace should exist");
    match session.st()[addons].get_child(name) {
        Some(SymbolKey::Module(key)) => key,
        other => panic!("{name} is not a loaded module: {other:?}"),
    }
}

// ---------------------------------------------------------------- 1. PreParser stop flag

/// A worker that is inside a module with many files stops at the next file when the pre-parser is
/// dropped: the files parsed are a small part of the module. Without the stop flag the drop joins a
/// worker that parses the whole module (all the files are in the cache afterwards).
#[test]
fn test_refs_guards_pre_parser_drop_stops_between_two_files() {
    const FILES: usize = 4000;
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let session = crate::common::create_init_session(&mut odoo, config);
    let first = module_key(&session, "pp_first");
    let big = module_key(&session, "pp_big");
    let big_path = PathBuf::from(&session.st()[big].path);

    // many python files, written after the module was loaded (the pre-parser walks the disk)
    let body: String = (0..40).map(|i| format!("def f{i}(a, b):\n    return [a + {i}, b * {i}]\n\n")).collect();
    let files: Vec<String> = (0..FILES)
        .map(|i| {
            let path = big_path.join(format!("gen_{i}.py"));
            fs::write(&path, &body).unwrap();
            path.sanitize()
        })
        .collect();
    let first_data = big_path.join("data").join("first.xml").sanitize();

    let pre_parser = PreParser::new(&session, &[first, big]);
    let cache = pre_parser.cache.clone();
    // the worker read the first data file: it is inside the module, before its python files
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while cache.take(&first_data).is_none() {
        assert!(std::time::Instant::now() < end, "the worker never read the first data file");
        std::thread::yield_now();
    }
    drop(pre_parser);

    let parsed = files.iter().filter(|path| cache.take(path).is_some()).count();
    assert!(
        parsed < FILES / 2,
        "dropping the pre-parser stops the worker between two files: {parsed} of {FILES} files were parsed"
    );
}

// ---------------------------------------------------------------- 2. terminate during a request

/// A request with safe points (Find References) aborts at the next safe point when the server
/// terminates (`terminate_rebuild`), and answers RequestCancelled; and not before.
#[test]
fn test_refs_guards_yield_point_aborts_on_terminate() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    session.sync_odoo.request_yield = Some(RequestYield::References);
    session.sync_odoo.request_abort = None;
    assert_eq!(SyncOdoo::yield_point(&mut session), Yield::Continue, "control: nothing stops the request");
    assert!(session.sync_odoo.request_abort.is_none());

    session.sync_odoo.terminate_rebuild.store(true, Ordering::SeqCst);
    assert_eq!(SyncOdoo::yield_point(&mut session), Yield::Abort);
    assert_eq!(session.sync_odoo.request_abort, Some(RequestAbort::Cancelled));
    // sticky: the later safe points of the request stop too
    assert_eq!(SyncOdoo::yield_point(&mut session), Yield::Abort);
    session.sync_odoo.terminate_rebuild.store(false, Ordering::SeqCst);
}

/// Rename and call hierarchy (`CancelOnly`) stop on terminate too.
#[test]
fn test_refs_guards_yield_point_aborts_on_terminate_for_cancel_only_requests() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    session.sync_odoo.request_yield = Some(RequestYield::CancelOnly);
    session.sync_odoo.terminate_rebuild.store(true, Ordering::SeqCst);
    assert_eq!(SyncOdoo::yield_point(&mut session), Yield::Abort);
    assert_eq!(session.sync_odoo.request_abort, Some(RequestAbort::Cancelled));
    session.sync_odoo.terminate_rebuild.store(false, Ordering::SeqCst);
}

// ---------------------------------------------------------------- 3. interrupted in build_pending_modules

const LIB: [&str; 4] = ["lib_a", "lib_bee", "lib_c", "lib_d"];

/// The `lib_*` modules are created by a request that stopped and are left unbuilt in `pending_modules`.
fn leave_pending_modules(session: &mut SessionInfo) {
    assert!(LIB.iter().all(|name| !loaded(session, name)));
    session.sync_odoo.request_yield = Some(RequestYield::References);
    session.sync_odoo.request_abort = Some(RequestAbort::Cancelled);
    session.sync_odoo.modules_added_at_runtime = false;
    let needles = [S!("lib.a"), S!("lib.bee"), S!("lib.c"), S!("lib.d")];
    SyncOdoo::load_modules_mentioning(session, &needles, false, false, None);
    assert!(LIB.iter().all(|name| loaded(session, name)), "the lib modules were created");
    // (a needle may match more modules than the lib ones)
    assert!(session.sync_odoo.pending_modules.len() >= LIB.len(), "the stop left them unbuilt in pending_modules");
    // the request is over
    session.sync_odoo.request_yield = None;
    session.sync_odoo.request_abort = None;
}

/// The background rebuild waits for a request: `interrupt_rebuild` is set (by the message
/// reader, on another thread) while the rebuild runs; the rebuild starts by clearing the flag, so
/// the test sets it once the rebuild started. It stops inside `build_pending_modules`, clears the
/// flag (it would stop every later rebuild otherwise), keeps the modules it did not build and
/// builds them at the next rebuild.
#[test]
fn test_refs_guards_background_rebuild_interrupted_in_pending_modules() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::time::{Duration, Instant};

    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    leave_pending_modules(&mut session);

    let flag = session.sync_odoo.interrupt_rebuild.clone();
    let finished = Arc::new(AtomicBool::new(false));
    flag.store(true, Ordering::SeqCst);
    let reader = {
        let (flag, finished) = (flag.clone(), finished.clone());
        std::thread::spawn(move || {
            let end = Instant::now() + Duration::from_secs(60);
            // the rebuild started: it cleared the flag
            while flag.load(Ordering::SeqCst) {
                if finished.load(Ordering::SeqCst) || Instant::now() > end { return; }
                std::thread::yield_now();
            }
            // a request arrives
            flag.store(true, Ordering::SeqCst);
        })
    };
    let done = BuildScheduler::process_rebuilds(&mut session, false);
    finished.store(true, Ordering::SeqCst);
    reader.join().unwrap();

    assert!(done, "an interrupted rebuild is not a shutdown");
    assert!(!flag.load(Ordering::SeqCst), "the interruption is consumed");
    assert!(session.sync_odoo.request_abort.is_none(), "not a request that stopped");
    let left = session.sync_odoo.pending_modules.len();
    assert!(left > 0, "the interrupted rebuild stopped before the last module: {left} modules stay pending");

    // the next rebuild (no request waits) builds them
    for _ in 0..5 {
        BuildScheduler::process_rebuilds(&mut session, false);
    }
    assert!(session.sync_odoo.pending_modules.is_empty(), "the next rebuild builds the pending modules");
    assert!(LIB.iter().all(|name| loaded(&session, name)));
    assert!(!flag.load(Ordering::SeqCst));
}

/// Control: without an interruption the first rebuild builds all the pending modules.
#[test]
fn test_refs_guards_background_rebuild_builds_pending_modules() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    leave_pending_modules(&mut session);
    BuildScheduler::process_rebuilds(&mut session, false);
    assert!(session.sync_odoo.pending_modules.is_empty());
    assert!(LIB.iter().all(|name| loaded(&session, name)));
}
