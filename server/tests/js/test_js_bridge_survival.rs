//! The bridge outlives what TypeScript 7.1 does to it (docs/work/js-impl/REVIEW-D.md: X1 and H1).
//!
//! TypeScript 7.1.1-rc panics (`tried to delete a non-existent entry`, in `configFileRegistryBuilder.didCloseFile`)
//! in some orders of open and close, and the bridge does not start it again: every hover, definition and completion
//! of JS and templates stays empty until the server restarts. These tests ask the one thing that matters: after the
//! sequence, TypeScript answers.
//!
//! * X1, any version: files of Odoo are opened and closed in the orders of the reviewer's probe (`p11.py`);
//! * a TypeScript process that is killed during the session: the next requests are answered after a restart, with
//!   the open files in their current text, and no second process is left at the end.
//!
//! One test function and one server per scenario, so that a red one does not hide the others. Gate: `TYPESCRIPT_COMMAND`
//! (otherwise a test skips). Files of Odoo are only opened (their text is sent as it is on the disk).

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use assert_fs::TempDir;
use lsp_types::Position;
use odoo_ls_server::S;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;
use crate::js_owl_helpers::edit::*;
#[cfg(target_os = "linux")]
use crate::test_typescript_bridge::lsp_processes_of;

// — the world —

const MANIFEST: &str = "{
    'name': 'Module Surv',
    'version': '1.0',
    'depends': ['web'],
    'assets': {
        'web.assets_backend': ['module_surv/static/src/**/*'],
    },
    'installable': True,
}
";

fn community() -> PathBuf {
    PathBuf::from(std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH"))
}

fn odoo_file(relative: &str) -> String {
    community().join("addons/web/static/src").join(relative).sanitize()
}

struct World {
    _temp: TempDir,
    root: PathBuf,
    command: String,
}

impl World {
    fn new(command: &str) -> World {
        let temp = TempDir::new().expect("temp addons root");
        let root = fs::canonicalize(temp.path()).unwrap();
        let module = root.join("module_surv");
        fs::create_dir_all(module.join("static/src")).unwrap();
        fs::write(module.join("__manifest__.py"), MANIFEST).unwrap();
        fs::write(module.join("__init__.py"), "").unwrap();
        World { _temp: temp, root, command: command.to_string() }
    }

    fn server(&self, ts_check: bool) -> (SyncOdoo, ConfigEntry) {
        let (mut odoo, mut config) = common::setup_server_with_typescript(true, &self.command);
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        config.set_string_list(ConfigKey::AddonsPaths, vec![community().join("addons").sanitize(), self.root.sanitize()]);
        if ts_check {
            config.set_bool(ConfigKey::TsCheck, true);
        }
        odoo.file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        odoo.file_mgr.add_workspace_folder(S!("surv_addons"), FileMgr::pathname2uri(&self.root.sanitize()));
        (odoo, config)
    }
}

/// The TypeScript of the machine, a world, the server and its session. A test that needs another Odoo skips.
macro_rules! boot {
    ($name:expr, $ts_check:expr, $world:ident, $session:ident) => {
        let Some(typescript_command) = common::typescript_command() else {
            eprintln!("skipping {}: set TYPESCRIPT_COMMAND to the tsc of TypeScript 7 to run it", $name);
            return;
        };
        let _one_typescript = crate::test_typescript_bridge::one_at_a_time();
        let $world = World::new(&typescript_command);
        let (mut odoo, config) = $world.server($ts_check);
        let (mut $session, _typescript_events) = common::create_init_session_with_typescript(&mut odoo, config);
        assert!($session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start with TYPESCRIPT_COMMAND={typescript_command:?}");
        eprintln!("Odoo version={}", $session.sync_odoo.version);
    };
}

/// The caret on the name of the class of a file of Odoo
fn class_at(doc: &Doc, class: &str) -> Position {
    doc.at(&format!("export class |{class} extends Component"))
}

/// TypeScript answers: the hover on the class name holds the name. A dead TypeScript answers nothing.
#[track_caller]
fn answers(session: &mut SessionInfo, doc: &Doc, class: &str, when: &str) {
    let hover = hover_at(session, doc, class_at(doc, class));
    assert!(hover.as_deref().is_some_and(|h| h.contains(class)), "{when}: hover on {class} of {} is {hover:?}, TypeScript is not answering", doc.path);
}

fn pause(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

// ———————————————————————————————————————————— X1: close and open ————————————————————————————————————————————————

const DIALOG: &str = "core/dialog/dialog.js";
const DROPDOWN: &str = "core/dropdown/dropdown.js";
const CHECKBOX: &str = "core/checkbox/checkbox.js";

#[test]
/// X1: open a JS file, close it, open another one, hover
fn test_survival_open_close_open() {
    boot!("test_survival_open_close_open", false, world, session);
    let mut first = Doc::open(&mut session, &odoo_file(DIALOG));
    pause(1500);
    first.close(&mut session);
    let second = Doc::open(&mut session, &odoo_file(DROPDOWN));
    pause(500);
    answers(&mut session, &second, "Dropdown", "after open, close, open");
}

#[test]
/// X1: the same after a hover on the first file
fn test_survival_open_hover_close_open() {
    boot!("test_survival_open_hover_close_open", false, world, session);
    let mut first = Doc::open(&mut session, &odoo_file(DIALOG));
    pause(1500);
    answers(&mut session, &first, "Dialog", "before the close");
    first.close(&mut session);
    let second = Doc::open(&mut session, &odoo_file(DROPDOWN));
    pause(500);
    answers(&mut session, &second, "Dropdown", "after hover, close, open");
}

#[test]
/// X1: the same after references on the first file, with and without a wait before the next file
fn test_survival_open_references_close_open() {
    boot!("test_survival_open_references_close_open", false, world, session);
    for wait in [0, 3000] {
        let mut first = Doc::open(&mut session, &odoo_file(DIALOG));
        pause(1500);
        let found = references_at(&mut session, &first, class_at(&first, "Dialog"));
        assert!(!found.is_empty(), "references of Dialog are empty before the close (wait {wait})");
        first.close(&mut session);
        pause(wait);
        let mut second = Doc::open(&mut session, &odoo_file(DROPDOWN));
        pause(500);
        answers(&mut session, &second, "Dropdown", &format!("after references, close, wait {wait} ms, open"));
        second.close(&mut session);
    }
}

#[test]
/// X1: two files open, one of them closed
fn test_survival_two_open_one_closed() {
    boot!("test_survival_two_open_one_closed", false, world, session);
    let mut first = Doc::open(&mut session, &odoo_file(DIALOG));
    let second = Doc::open(&mut session, &odoo_file(CHECKBOX));
    pause(1500);
    let _ = references_at(&mut session, &first, class_at(&first, "Dialog"));
    first.close(&mut session);
    answers(&mut session, &second, "CheckBox", "after one of two files was closed");
    let third = Doc::open(&mut session, &odoo_file(DROPDOWN));
    answers(&mut session, &third, "Dropdown", "after a third file was opened");
    answers(&mut session, &second, "CheckBox", "the second file again");
}

#[test]
/// X1: a template is closed
fn test_survival_template_closed() {
    boot!("test_survival_template_closed", false, world, session);
    let component = Doc::open(&mut session, &odoo_file(DIALOG));
    let mut template = Doc::open(&mut session, &odoo_file("core/dialog/dialog.xml"));
    pause(1500);
    let _ = hover_at(&mut session, &template, template.at("t-name=\"web.|Dialog\""));
    template.close(&mut session);
    pause(500);
    answers(&mut session, &component, "Dialog", "after its template was closed");
    let other = Doc::open(&mut session, &odoo_file(DROPDOWN));
    answers(&mut session, &other, "Dropdown", "after a file was opened next");
}

#[test]
/// X1: a file is closed while `ts_check` is on
fn test_survival_close_under_ts_check() {
    boot!("test_survival_close_under_ts_check", true, world, session);
    let mut first = Doc::open(&mut session, &odoo_file(DIALOG));
    pause(1500);
    answers(&mut session, &first, "Dialog", "ts_check, before the close");
    first.close(&mut session);
    let second = Doc::open(&mut session, &odoo_file(DROPDOWN));
    pause(500);
    answers(&mut session, &second, "Dropdown", "ts_check, after close and open");
}

// ———————————————————————————————————————————— the process is killed ————————————————————————————————————————————————

fn install_root(command: &str) -> String {
    Path::new(command).parent().and_then(Path::parent).and_then(Path::parent).expect("an install directory").to_string_lossy().to_string()
}

fn parent_of(pid: u32) -> Option<u32> {
    fs::read_to_string(format!("/proc/{pid}/stat")).ok()
        .and_then(|stat| stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().nth(1).and_then(|p| p.parse::<u32>().ok())))
}

fn kill(pid: u32) {
    let _ = std::process::Command::new("kill").args(["-9", &pid.to_string()]).status();
}

#[test]
/// A TypeScript process that is killed during the session: the next requests are answered again after a restart, with
/// the open files in their current text, and no second process is left at the end.
fn test_survival_typescript_killed_in_the_session() {
    let Some(command) = common::typescript_command() else {
        eprintln!("skipping test_survival_typescript_killed_in_the_session: set TYPESCRIPT_COMMAND to run it");
        return;
    };
    let root = install_root(&command);
    let _one_typescript = crate::test_typescript_bridge::one_at_a_time();
    let others = lsp_processes_of(&root); // not ours: whatever runs (or still exits) before this test
    let ours_now = |others: &[u32]| -> Vec<u32> { lsp_processes_of(&root).into_iter().filter(|p| !others.contains(p)).collect() };
    {
        let world = World::new(&command);
        let (mut odoo, config) = world.server(false);
        let (mut session, _events) = common::create_init_session_with_typescript(&mut odoo, config);
        assert!(session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start");
        // a second open file, sent before this one after the restart (the order of the paths)
        let _checkbox = Doc::open(&mut session, &odoo_file(CHECKBOX));
        let mut dropdown = Doc::open(&mut session, &odoo_file(DROPDOWN));
        pause(1500);
        answers(&mut session, &dropdown, "Dropdown", "before the kill");
        let before = ours_now(&others);
        assert!(!before.is_empty(), "no TypeScript process of this test found");

        // the file changes in the editor, then the process dies
        let edited = dropdown.text().replacen("export class Dropdown extends Component {", "export class Dropdown extends Component {\n    restartProbe = 41;", 1);
        assert_ne!(edited, dropdown.text());
        dropdown.set_text(&mut session, &edited);
        let me = std::process::id();
        for pid in before.iter().filter(|p| parent_of(**p) == Some(me)) {
            kill(*pid);
        }
        pause(300);

        // requests after it: answered again after a restart (the first may be the one that finds out)
        let mut answered = None;
        for attempt in 0..3 {
            let hover = hover_at(&mut session, &dropdown, dropdown.at("restart|Probe = 41"));
            if hover.as_deref().is_some_and(|h| h.contains("restartProbe")) {
                answered = Some(attempt);
                break;
            }
            pause(1500);
        }
        assert!(answered.is_some(), "three requests after the kill got no answer about the current text (`restartProbe` is in the editor, not on disk)");
        // another file, opened after the restart
        let second = Doc::open(&mut session, &odoo_file(DIALOG));
        pause(500);
        answers(&mut session, &second, "Dialog", "a file opened after the restart");

        // closing a file that was open over the restart does not end the new process
        let restarted = ours_now(&others);
        dropdown.close(&mut session);
        pause(1000);
        answers(&mut session, &second, "Dialog", "after a file that was open over the restart was closed");
        assert_eq!(restarted, ours_now(&others), "TypeScript died at the close of a file that was open over the restart");

        let after = ours_now(&others);
        let killed_alive: Vec<&u32> = after.iter().filter(|p| before.contains(p) && parent_of(**p) == Some(me)).collect();
        assert!(killed_alive.is_empty(), "the killed process is still there: {killed_alive:?}");
        assert!(after.len() <= before.len(), "a second TypeScript process after the restart: before {before:?}, after {after:?}");
    }
    // the session is dropped: nothing is left
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut left = ours_now(&others);
    while !left.is_empty() && Instant::now() < deadline {
        pause(100);
        left = ours_now(&others);
    }
    left.iter().for_each(|pid| kill(*pid));
    assert!(left.is_empty(), "TypeScript processes left at the end: {left:?} (killed by this test)");
}
