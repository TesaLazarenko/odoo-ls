//! `odoo/tests/common.py` (19.0, 20.0) imports from the module `bus`, of an addons path: Odoo itself is built before the
//! addons paths are added to `odoo.addons`, and what it imports from them is found once the modules are built, also when
//! Odoo is outside the workspace and the file is opened.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{DidOpenTextDocumentParams, TextDocumentItem};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::utils::PathSanitizer;

#[test]
fn test_core_imports() {
    for with_bus in [true, false] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let mut files = vec![
            ("ws_mod/__manifest__.py", if with_bus { "{'name': 'ws_mod', 'depends': ['bus']}\n" } else { "{'name': 'ws_mod', 'depends': ['base']}\n" }),
            ("ws_mod/__init__.py", ""),
        ];
        if with_bus {
            files.extend([
                ("bus/__manifest__.py", "{'name': 'bus', 'depends': ['base']}\n"),
                ("bus/__init__.py", "from . import models\n"),
                ("bus/models/__init__.py", "from . import bus\n"),
                ("bus/models/bus.py", "class BusBus:\n    pass\n"),
                // `_kick_all` is missing: it stays reported
                ("bus/websocket.py", "class CloseCode:\n    KILL_NOW = 1\n\n\nclass WebsocketConnectionHandler:\n    pass\n"),
            ]);
        }
        for (file, text) in files {
            fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
            fs::write(root.join(file), text).unwrap();
        }
        let (mut odoo, mut config) = crate::common::setup_server(true);
        config.set_string_list(ConfigKey::AddonsPaths, [root.sanitize()]);
        config.set_str(ConfigKey::ModulesScope, S!("dependencies"));
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        odoo.file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.sanitize()));
        let mut session = crate::common::create_init_session_full(&mut odoo, config);
        if session.sync_odoo.version.major < 19 {
            eprintln!("Skipping test_core_imports: Odoo before 19.0 has no such import");
            return;
        }
        assert_eq!(session.sync_odoo.modules.contains_key("bus"), with_bus, "no module is loaded for a file of Odoo");
        let common = Path::new(&std::env::var("COMMUNITY_PATH").unwrap()).join("odoo").join("tests").join("common.py").sanitize();
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&common), language_id: S!("python"), version: 1, text: fs::read_to_string(&common).unwrap() },
        });
        BuildScheduler::process_rebuilds(&mut session, false);
        let info = session.file_mgr().get_file_info(&common).expect("odoo/tests/common.py was read");
        let (_, diagnostics, _) = FileInfo::lsp_diagnostics(&session, info).unwrap();
        let mut reported: Vec<&str> = diagnostics.iter().map(|d| d.message.as_str()).filter(|m| m.starts_with("odoo.addons.")).collect();
        reported.sort();
        if with_bus {
            assert_eq!(reported, ["odoo.addons.bus.websocket._kick_all not found"]);
        } else {
            assert!(reported.contains(&"odoo.addons.bus.websocket.CloseCode not found"), "{reported:?}");
        }
    }
}
