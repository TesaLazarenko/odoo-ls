//! Two addons paths with a module of the same name: Odoo loads the first one in the order of
//! `odoo.addons.__path__` (the addons paths of the configuration, then the `addons` folder of
//! Odoo if they do not list it), and the later one is reported on its manifest.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::NumberOrString;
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
        let mut session = crate::common::create_init_session(&mut odoo, config);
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
