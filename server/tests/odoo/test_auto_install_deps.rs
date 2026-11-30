//! An `auto_install` module triggered by the dependencies of a module is installed whenever that
//! module is: its models, members and XML ids are not reported as out of the dependencies.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::NumberOrString;
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::utils::PathSanitizer;

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn module(root: &Path, name: &str, manifest: &str, models: &str) {
    write(root, &format!("{name}/__manifest__.py"), manifest);
    write(root, &format!("{name}/__init__.py"), "from . import models\n");
    write(root, &format!("{name}/models.py"), models);
}

const USER_CODE: &str = "from odoo import models\n\n\nclass U(models.Model):\n    _inherit = 'lib.a'\n\n    def f(self):\n        self.env['lib.ab']\n        self.env.ref('lib_ab.ab_record')\n        return self.x_ab\n";

#[test]
fn test_auto_install_is_in_dependencies() {
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        let model = |name: &str| format!("from odoo import fields, models\n\n\nclass M(models.Model):\n    _name = '{name}'\n    _description = '{name}'\n\n    name = fields.Char()\n");
        module(&lib, "lib_a", "{'name': 'lib_a', 'depends': ['base']}\n", &model("lib.a"));
        module(&lib, "lib_b", "{'name': 'lib_b', 'depends': ['base']}\n", &model("lib.b"));
        module(&lib, "lib_ab", "{'name': 'lib_ab', 'depends': ['lib_a', 'lib_b'], 'auto_install': True, 'data': ['data.xml']}\n",
            "from odoo import fields, models\n\n\nclass AB(models.Model):\n    _name = 'lib.ab'\n    _description = 'ab'\n\n\nclass A(models.Model):\n    _inherit = 'lib.a'\n\n    x_ab = fields.Char()\n");
        write(&lib, "lib_ab/data.xml", "<odoo>\n    <record id=\"ab_record\" model=\"lib.ab\"/>\n</odoo>\n");
        // both dependencies: lib_ab is installed with it
        module(&ws, "ws_both", "{'name': 'ws_both', 'depends': ['lib_a', 'lib_b']}\n", USER_CODE);
        // only one: lib_ab is not
        module(&ws, "ws_one", "{'name': 'ws_one', 'depends': ['lib_a']}\n", USER_CODE);

        let (mut odoo, mut config) = crate::common::setup_server(true);
        config.set_string_list(ConfigKey::AddonsPaths, [lib.sanitize(), ws.sanitize()]);
        config.set_str(ConfigKey::ModulesScope, S!(scope));
        {
            let file_mgr = &mut odoo.file_mgr;
            let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
            file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
            file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
        }
        let mut session = crate::common::create_init_session(&mut odoo, config);
        let both = ws.join("ws_both").join("models.py").sanitize();
        let one = ws.join("ws_one").join("models.py").sanitize();
        let published = crate::common::get_diagnostics_for_paths(&mut session, &[both.clone(), one.clone()]);
        let codes = |path: &String| -> Vec<(u32, String)> {
            let mut codes: Vec<(u32, String)> = published.get(path).into_iter().flatten().filter_map(|d| match &d.code {
                Some(NumberOrString::String(code)) => Some((d.range.start.line, code.clone())),
                _ => None,
            }).collect();
            codes.sort();
            codes
        };
        assert_eq!(codes(&both), [], "lib_ab is installed with lib_a and lib_b ({scope})");
        assert_eq!(codes(&one), [(7, S!("OLS03001")), (8, S!("OLS05078")), (9, S!("OLS03028"))], "lib_ab is not installed with lib_a only ({scope})");
    }
}
