use odoo_ls_server::core::build_scheduler::BuildScheduler;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::{env, fs};
use std::path::Path;
use lsp_types::TextDocumentContentChangeEvent;
use odoo_ls_server::S;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::utils::get_python_command;
use odoo_ls_server::{core::{config::{ConfigKey, ConfigEntry}, entry_point::EntryPointMgr, odoo::{CoreSource, SyncOdoo}}, threads::{SessionInfo, ThreadMessage}, utils::PathSanitizer as _};

use tracing::{info, level_filters::LevelFilter};
use tracing_subscriber::FmtSubscriber;

pub fn setup_server(with_odoo: bool) -> (SyncOdoo, ConfigEntry) {

    let subscriber = FmtSubscriber::builder()
        .with_max_level(LevelFilter::INFO)
        .with_ansi(false)
        .with_test_writer()
        .finish();
    let _ = tracing::subscriber::set_global_default(subscriber);

    let community_path = if with_odoo {
        Some(env::var("COMMUNITY_PATH").expect("Please provide COMMUNITY_PATH environment variable with a valid path to your Odoo Community folder"))
    } else {
        None
    };
    let mut server = SyncOdoo::new();
    server.load_odoo_addons = false;
    // modules_scope = "dependencies": never write the module index into the user cache
    server.module_index_cache_dir = None;

    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    info!("Test addons path: {:?}", test_addons_path);

    let mut config = ConfigEntry::new();
    config.set_string_list(ConfigKey::AddonsPaths, [test_addons_path.sanitize()]);
    server.file_mgr.add_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons_path.sanitize()));
    if let Some(odoo_path) = community_path.map(|x| Path::new(&x).sanitize()) {
        config.set_str(ConfigKey::OdooPath, odoo_path);
    }
    let Some(python_cmd) = get_python_command() else {
        panic!("Python not found")
    };
    config.set_str(ConfigKey::PythonPath, python_cmd);
    config.set_str(ConfigKey::DiagMissingImports, S!("all"));
    // Lets the whole suite run with a tiny AST/text cache budget (e.g. 1 MB), so that
    // every flow is exercised with ASTs evicted and rebuilt from disk.
    if let Ok(size) = env::var("OLS_TEST_AST_CACHE_SIZE") {
        config.set_u64(ConfigKey::AstCacheSize, size.parse().expect("OLS_TEST_AST_CACHE_SIZE must be a number of MB"));
    }
    (server, config)
}

/// Where a session of the tests takes the core of the server from (the package `odoo`, see [`CoreSource`])
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoreMode {
    /// Loads it, as the real server does
    Full,
    /// A copy of the one that this process loaded once
    Copy,
}

type CoreSlot = Arc<Mutex<Option<SyncOdoo>>>;

/// The cores of this process, by the configuration they were loaded with
static CORES: LazyLock<Mutex<HashMap<String, CoreSlot>>> = LazyLock::new(Default::default);

/// The slot of a core, locked; a panic of the test that was filling it leaves it empty, not unusable.
fn lock<T>(slot: &Mutex<T>) -> MutexGuard<'_, T> {
    slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn core_slot(odoo: &SyncOdoo, config: &ConfigEntry, kind: &str) -> CoreSlot {
    let key = format!("{kind}\nreference_index = {}\n{}", odoo.reference_index, config.fingerprint());
    lock(&CORES).entry(key).or_default().clone()
}

/// Why the server cannot use the core of another one, whatever this core is
fn needs_own_core(odoo: &SyncOdoo, config: &ConfigEntry) -> Option<&'static str> {
    if config.odoo_path().is_none() {
        Some("no Odoo is configured")
    } else if !odoo.opened_files.is_empty() {
        Some("a file is open before the start")
    } else {
        None
    }
}

/// Whether a workspace folder of `odoo` and an entry point of `core` contain one another: the symbols of a core say
/// whether they are in the workspace.
fn workspace_meets_core(odoo: &SyncOdoo, core: &SyncOdoo) -> bool {
    odoo.file_mgr.get_processed_workspace_folders().iter().any(|(_, folder)| {
        core.entry_point_mgr.iter_all().any(|entry| {
            let path = Path::new(core.entry_point_mgr[entry].path());
            path.starts_with(folder) || Path::new(folder).starts_with(path)
        })
    })
}

fn init_session_with_core<'a>(odoo: &'a mut SyncOdoo, config: ConfigEntry, core: CoreSource) -> SessionInfo<'a> {
    let (s, r) = crossbeam_channel::unbounded();
    let mut session = SessionInfo::new_from_custom_channel(s.clone(), r.clone(), None, odoo);
    session.sync_odoo.test_mode = true;
    SyncOdoo::init_with_core(&mut session, config, core);
    session
}

/// The first session with a configuration loads the core and leaves a copy of it; the next ones copy it. A session that
/// cannot share loads its own. The lock is held only while the core is loaded or copied, not for the modules after it.
fn create_shared_session<'a>(odoo: &'a mut SyncOdoo, config: ConfigEntry) -> SessionInfo<'a> {
    if needs_own_core(odoo, &config).is_some() {
        println!("OLS_CORE full env");
        return init_session_with_core(odoo, config, CoreSource::Build);
    }
    let slot = core_slot(odoo, &config, "env");
    let guard = lock(&slot);
    if let Some(core) = guard.as_ref() {
        if workspace_meets_core(odoo, core) {
            drop(guard);
            println!("OLS_CORE full env");
            return init_session_with_core(odoo, config, CoreSource::Build);
        }
        let core = Box::new(core.clone());
        drop(guard);
        println!("OLS_CORE copy env");
        return init_session_with_core(odoo, config, CoreSource::Copy(core));
    }
    let mut guard = Some(guard);
    let mut said = "full";
    let session = init_session_with_core(odoo, config, CoreSource::BuildAndKeep(&mut |core| {
        if let Some(mut guard) = guard.take()
            // a start whose Python could not be asked is that of one test, not of all
            && core.has_valid_python
            && !workspace_meets_core(&core, &core)
        {
            *guard = Some(core);
            said = "built";
        }
    }));
    println!("OLS_CORE {said} env");
    session
}

/// The session of a test: with its own core, or with a shared one when `OLS_TEST_SHARED_CORE` is set (`1`, or `all`,
/// which shares it with [`create_init_session_full`] too). Only the final check sets it.
pub fn create_init_session<'a>(odoo: &'a mut SyncOdoo, config: ConfigEntry) -> SessionInfo<'a> {
    match env::var("OLS_TEST_SHARED_CORE").as_deref() {
        Ok("1" | "all") => create_shared_session(odoo, config),
        Ok(other) if !other.is_empty() => panic!("OLS_TEST_SHARED_CORE is \"{other}\": 1 or all are known"),
        _ => {
            println!("OLS_CORE full env");
            init_session_with_core(odoo, config, CoreSource::Build)
        }
    }
}

/// [`create_init_session`] for the tests of the start itself: the core is loaded, but with `OLS_TEST_SHARED_CORE=all`
pub fn create_init_session_full<'a>(odoo: &'a mut SyncOdoo, config: ConfigEntry) -> SessionInfo<'a> {
    if env::var("OLS_TEST_SHARED_CORE").is_ok_and(|value| value == "all") {
        return create_shared_session(odoo, config);
    }
    println!("OLS_CORE full env");
    init_session_with_core(odoo, config, CoreSource::Build)
}

/// A session with the core the test asks for, whatever the environment says. The core that is copied was loaded by a
/// server of its own, with another workspace, other addons paths and other settings than those of any test.
pub fn create_init_session_in<'a>(mode: CoreMode, odoo: &'a mut SyncOdoo, config: ConfigEntry) -> SessionInfo<'a> {
    if mode == CoreMode::Full {
        println!("OLS_CORE full explicit");
        return init_session_with_core(odoo, config, CoreSource::Build);
    }
    if let Some(reason) = needs_own_core(odoo, &config) {
        panic!("the core cannot be copied: {reason}");
    }
    let slot = core_slot(odoo, &config, "explicit");
    let mut guard = lock(&slot);
    if guard.is_none() {
        let empty = assert_fs::TempDir::new().expect("temp dir for the server of the core");
        let folder = fs::canonicalize(empty.path()).expect("the temp dir exists").sanitize();
        let mut other = SyncOdoo::new();
        other.load_odoo_addons = false;
        other.module_index_cache_dir = None;
        other.reference_index = odoo.reference_index;
        other.file_mgr.add_workspace_folder(S!("core"), FileMgr::pathname2uri(&folder));
        let mut other_config = config.clone();
        other_config.set_string_list(ConfigKey::AddonsPaths, [folder]);
        other_config.set_str(ConfigKey::ModulesScope, S!("all"));
        let mut kept = None;
        init_session_with_core(&mut other, other_config, CoreSource::BuildAndKeep(&mut |core| kept = Some(core)));
        println!("OLS_CORE built explicit");
        let kept: SyncOdoo = kept.expect("the core of Odoo is loaded");
        assert!(kept.has_valid_python, "the core was loaded without its Python");
        *guard = Some(kept);
    }
    let core = guard.as_ref().expect("filled above");
    assert!(!workspace_meets_core(odoo, core), "the core cannot be copied: the workspace contains a part of it, or is in it");
    let core = Box::new(core.clone());
    drop(guard);
    println!("OLS_CORE copy explicit");
    init_session_with_core(odoo, config, CoreSource::Copy(core))
}

/// The command that starts TypeScript 7 for the JS suites: the `tsc` of TypeScript 7 (the server adds
/// `--lsp --stdio` itself), from `TYPESCRIPT_COMMAND`. `None` when unset or blank: the suites skip.
pub fn typescript_command() -> Option<String> {
    match env::var("TYPESCRIPT_COMMAND") {
        Ok(command) if !command.trim().is_empty() => Some(command),
        _ => None,
    }
}

/// [`setup_server`], with the configuration resolved from an `odools.toml` that sets `typescript_command`.
/// The key is written in a file, not set with a `ConfigKey`, so that this crate of tests compiles before
/// the key exists: a missing key then shows as a failing test, not as a build error of the whole suite.
/// Everything [`setup_server`] puts in the configuration is put here; callers may still override with `set_*`.
pub fn setup_server_with_typescript(with_odoo: bool, typescript_command: &str) -> (SyncOdoo, ConfigEntry) {
    let (server, _) = setup_server(with_odoo);
    let dir = assert_fs::TempDir::new().expect("temp dir for odools.toml");
    let test_addons_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    let python_cmd = get_python_command().expect("Python not found");
    let mut toml = String::from("[[config]]\nname = \"default\"\n");
    toml.push_str(&format!("addons_paths = [{:?}]\n", test_addons_path.sanitize()));
    if with_odoo {
        let odoo = env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH");
        toml.push_str(&format!("odoo_path = {:?}\n", Path::new(&odoo).sanitize()));
    }
    toml.push_str(&format!("python_path = {python_cmd:?}\n"));
    toml.push_str("diag_missing_imports = \"all\"\n");
    if let Ok(size) = env::var("OLS_TEST_AST_CACHE_SIZE") {
        toml.push_str(&format!("ast_cache_size = {size}\n"));
    }
    toml.push_str(&format!("typescript_command = {typescript_command:?}\n"));
    fs::write(dir.path().join("odools.toml"), toml).expect("write odools.toml");
    let mut resolver = SyncOdoo::new();
    resolver.file_mgr.add_workspace_folder(S!("ts_config"), FileMgr::pathname2uri(&dir.path().sanitize()));
    let mut session = SessionInfo::new(&mut resolver);
    let (mut entries, view) = odoo_ls_server::core::config::get_configuration(&mut session).expect("odools.toml should resolve");
    let unknown: Vec<String> = view.diagnostic_messages().iter().filter_map(|m| m["message"].as_str().map(str::to_string)).collect();
    assert!(unknown.iter().all(|m| !m.contains("typescript_command")), "typescript_command is not a config key yet: {unknown:?}");
    (server, entries.remove("default").expect("default profile"))
}

/// Same as [`create_init_session`], but with the channel to the main thread the TypeScript bridge
/// needs: `SyncOdoo::init` only starts TypeScript when the session can send to it. The returned
/// receiver carries the diagnostics TypeScript pushes; keep it alive for as long as the session,
/// since dropping it makes the bridge's reader thread fail on every send.
pub fn create_init_session_with_typescript<'a>(odoo: &'a mut SyncOdoo, config: ConfigEntry) -> (SessionInfo<'a>, crossbeam_channel::Receiver<ThreadMessage>) {
    let (s, r) = crossbeam_channel::unbounded();
    let (sender_to_main, receiver_from_threads) = crossbeam_channel::unbounded();
    let mut session = SessionInfo::new_from_custom_channel(s.clone(), r.clone(), Some(sender_to_main), odoo);
    session.sync_odoo.test_mode = true;
    println!("OLS_CORE full env");
    SyncOdoo::init(&mut session, config);
    (session, receiver_from_threads)
}

pub fn prepare_custom_entry_point(session: &mut SessionInfo, path: &str){
    let ep_path = Path::new(path).sanitize_cow();
    let text = fs::read_to_string(path).expect("unable to read provided path");
    let event = [TextDocumentContentChangeEvent{
        range: None,
        range_length: None,
        text}];
    let content = Some(event.as_slice());
    EntryPointMgr::create_new_custom_entry_for_path(session, &ep_path, &ep_path);
    let (_file_updated, _file_info) = FileMgr::update_file_info(session, path, content, Some(1), false);
    BuildScheduler::process_rebuilds(session, false);
}
