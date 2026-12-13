//! rc58-refs X14 / B1a (T6): an opened file of a module that is loaded on demand keeps the
//! editor text, not the disk content.
//!
//! B1 (SPEC) puts a `PreParser` around the module loop of `SyncOdoo::load_index_modules`: worker
//! threads read and parse the files of the modules to build ahead of the build, and
//! `FileMgr::update_file_info` slots the payload in through `take_preloaded` without the hash
//! check (file_mgr.rs, "no need to gate on hash change: pre-parser only runs on first build").
//! A file the editor has open (unsaved text that differs from the disk) must not take that
//! payload: B1a.
//!
//! These tests PASS today: `load_index_modules` runs no PreParser, so nothing reads the disk
//! copy of an opened file. They guard B1/B1a: they must stay green when B1 lands, and turn red
//! if B1 lands without B1a. The batches have 4 or more modules (the PreParser threshold); the
//! opened file is a module loaded on demand, never one of the batch's own modules once built
//! (opening a file loads its module first), so the guard is for the state the B1 code runs on.
//!
//! Fixture (temp dir): `lib/lib_a..lib_f` (model `lib.<x>`, `modules_scope = "dependencies"`);
//! `ws/ws_mod` (the workspace) references `lib.b` .. `lib.f` in its code, so the start loads
//! them on demand in one batch (`load_on_demand`).

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_types::{DidOpenTextDocumentParams, TextDocumentItem};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

const NAMES: [&str; 11] = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"];

fn disk_model(name: &str) -> String {
    format!("from odoo import fields, models\n\n\nclass M(models.Model):\n    _name = 'lib.{name}'\n    _description = 'lib.{name}'\n\n    name = fields.Char()\n")
}

/// The text of the editor: not what is on the disk (a field more, and a marker comment).
fn editor_model(name: &str) -> String {
    format!("{}    x_editor_{name} = fields.Char()\n\n# EDITOR TEXT (unsaved)\n", disk_model(name))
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
    for name in NAMES {
        let dir = lib.join(format!("lib_{name}"));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("__manifest__.py"), format!("{{'name': 'lib_{name}', 'depends': ['base']}}\n")).unwrap();
        fs::write(dir.join("__init__.py"), "from . import models\n").unwrap();
        // g .. k only mention a marker word, for the second load
        let mut models = disk_model(name);
        if "ghijk".contains(name) {
            models.push_str("\n# batch_marker_word\n");
        }
        fs::write(dir.join("models.py"), models).unwrap();
    }
    let dir = ws.join("ws_mod");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("__manifest__.py"), "{'name': 'ws_mod', 'depends': ['base']}\n").unwrap();
    fs::write(dir.join("__init__.py"), "from . import models\n").unwrap();
    let uses: String = ["b", "c", "d", "e", "f"].iter().map(|n| format!("    def use_{n}(self):\n        return self.env['lib.{n}']\n\n")).collect();
    fs::write(dir.join("models.py"), format!("from odoo import models\n\n\nclass W(models.Model):\n    _name = 'ws.model'\n\n{uses}")).unwrap();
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

fn open(session: &mut SessionInfo, path: &Path, text: &str) {
    Odoo::handle_did_open(session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: FileMgr::pathname2uri(&path.sanitize()),
            language_id: "python".to_string(),
            version: 1,
            text: text.to_string(),
        },
    });
}

/// The text the server holds for `path`.
fn held_text(session: &SessionInfo, path: &Path) -> String {
    let key = session.file_mgr().get_file_info(&path.sanitize()).unwrap_or_else(|| panic!("no file info for {}", path.display()));
    session.file_mgr()[key].text_document().unwrap_or_else(|| panic!("no text for {}", path.display())).contents().to_string()
}

/// Files opened while indexing (unsaved text) in modules that the start loads on demand with
/// the other modules the workspace code references: the editor text stays.
#[test]
fn test_refs_opened_text_x14_file_opened_while_indexing_keeps_editor_text() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let (c, e) = (fx.lib.join("lib_c").join("models.py"), fx.lib.join("lib_e").join("models.py"));
    let (s, r) = crossbeam_channel::unbounded();
    let mut session = SessionInfo::new_from_custom_channel(s, r, None, &mut odoo);
    session.sync_odoo.test_mode = true;
    // didOpen before the indexing is done: the text is kept, the module is loaded afterwards
    open(&mut session, &c, &editor_model("c"));
    open(&mut session, &e, &editor_model("e"));
    SyncOdoo::init(&mut session, config);

    for name in ["lib_b", "lib_c", "lib_d", "lib_e", "lib_f"] {
        assert!(loaded(&session, name), "{name} is referenced by the workspace (or has an open file) and loaded on demand");
    }
    assert!(!loaded(&session, "lib_a") && !loaded(&session, "lib_g"), "the modules nothing references stay unloaded");
    assert_eq!(held_text(&session, &c), editor_model("c"), "the editor text of lib_c, not the disk content");
    assert_eq!(held_text(&session, &e), editor_model("e"), "the editor text of lib_e, not the disk content");
    // a module of the same batch whose file is not open reads the disk
    assert_eq!(held_text(&session, &fx.lib.join("lib_d").join("models.py")), disk_model("d"));
}

/// A file opened after the start, then more than four modules loaded on demand in one call (as
/// Find References does with `load_modules_mentioning`): the editor text stays.
#[test]
fn test_refs_opened_text_x14_file_opened_before_a_batch_keeps_editor_text() {
    let fx = fixture();
    let (mut odoo, config) = server(&fx);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let g = fx.lib.join("lib_g").join("models.py");
    assert!(!loaded(&session, "lib_g"));
    open(&mut session, &g, &editor_model("g"));
    assert!(loaded(&session, "lib_g"), "opening a file loads its module");

    // lib_h .. lib_k mention the marker word, and lib_g (loaded) and lib_a, lib_b .. spell nothing: five modules
    for name in ["lib_a", "lib_h", "lib_i", "lib_j", "lib_k"] {
        assert!(!loaded(&session, name), "{name} is not loaded before the references");
    }
    let needles = vec![S!("batch_marker_word"), S!("lib.a")];
    assert!(SyncOdoo::load_modules_mentioning(&mut session, &needles, false, false, None), "modules were loaded");
    BuildScheduler::process_rebuilds(&mut session, false);
    for name in ["lib_h", "lib_i", "lib_j", "lib_k"] {
        assert!(loaded(&session, name), "{name} mentions the marker word and is loaded");
    }
    assert_eq!(held_text(&session, &g), editor_model("g"), "the editor text of the opened lib_g, not the disk content");
    assert_eq!(held_text(&session, &fx.lib.join("lib_h").join("models.py")), format!("{}\n# batch_marker_word\n", disk_model("h")));
}
