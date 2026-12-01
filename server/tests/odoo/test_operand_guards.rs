//! A model or a field of an optional module, used behind a runtime check of that module in the operands
//! evaluated before it (`and`, `or`, a conditional expression), or after `if <not there>: raise`.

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

const GUARDED: &str = "from odoo import models


class G(models.Model):
    _name = 'ws.g'
    _description = 'g'

    def and_guard(self):
        return 'lib.x' in self.env and self.env['lib.x'].search_count([])

    def or_guard(self):
        return 'lib.x' not in self.env or self.env['lib.x'].search_count([])

    def if_guard(self):
        return self.env['lib.x'] if 'lib.x' in self.env else None

    def else_guard(self):
        return None if 'lib.x' not in self.env else self.env['lib.x']

    def field_guard(self):
        records = self.env['lib.a']
        return 'opt_field' in records._fields and records.search([('opt_field', '=', 1)])

    def raise_guard(self):
        records = self.env['lib.a']
        if 'opt_field' not in records._fields:
            raise ValueError('lib_x')
        return records.search([('opt_field', '=', 2)])

    def unguarded(self):
        records = self.env['lib.a']
        records.search([('opt_field', '=', 3)])
        return 'lib.y' in self.env and self.env['lib.x']
";

#[test]
fn test_operand_guards() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    module(&lib, "lib_a", "{'name': 'lib_a', 'depends': ['base']}\n",
        "from odoo import fields, models\n\n\nclass A(models.Model):\n    _name = 'lib.a'\n    _description = 'a'\n\n    name = fields.Char()\n");
    module(&lib, "lib_x", "{'name': 'lib_x', 'depends': ['lib_a']}\n",
        "from odoo import fields, models\n\n\nclass X(models.Model):\n    _name = 'lib.x'\n    _description = 'x'\n\n\nclass A(models.Model):\n    _inherit = 'lib.a'\n\n    opt_field = fields.Char()\n");
    module(&lib, "lib_y", "{'name': 'lib_y', 'depends': ['base']}\n",
        "from odoo import models\n\n\nclass Y(models.Model):\n    _name = 'lib.y'\n    _description = 'y'\n");
    module(&ws, "ws_g", "{'name': 'ws_g', 'depends': ['lib_a']}\n", GUARDED);

    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [lib.sanitize(), ws.sanitize()]);
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    }
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = ws.join("ws_g").join("models.py").sanitize();
    let published = crate::common::get_diagnostics_for_paths(&mut session, std::slice::from_ref(&path));
    let mut codes: Vec<(u32, String)> = published.get(&path).into_iter().flatten().filter_map(|d| match &d.code {
        Some(NumberOrString::String(code)) => Some((d.range.start.line + 1, code.clone())),
        _ => None,
    }).collect();
    codes.sort();
    let lines: Vec<&str> = GUARDED.lines().collect();
    let described: Vec<String> = codes.iter().map(|(line, code)| format!("{line} {code}: {}", lines[*line as usize - 1].trim())).collect();
    assert_eq!(codes.iter().map(|(line, _)| *line).collect::<Vec<_>>(), vec![32, 33],
        "only the unguarded uses are reported (a check of another module guards nothing): {described:?}");
}
