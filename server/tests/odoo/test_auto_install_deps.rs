//! An `auto_install` module triggered by the dependencies of a module is installed whenever that
//! module is, and so are its own dependencies: their models, members and XML ids are not reported
//! as out of the dependencies.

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
        // as `account` installs `account_payment` (`auto_install: ['account']`), and so `payment`
        module(&lib, "lib_pay", "{'name': 'lib_pay', 'depends': ['base']}\n", &model("lib.pay"));
        module(&lib, "lib_a_pay", "{'name': 'lib_a_pay', 'depends': ['lib_a', 'lib_pay'], 'auto_install': ['lib_a']}\n", "");
        let pay_code = "from odoo import models\n\n\nclass P(models.Model):\n    _name = 'ws.p'\n    _description = 'p'\n\n    def f(self):\n        return self.env['lib.pay']\n";
        module(&ws, "ws_pay", "{'name': 'ws_pay', 'depends': ['lib_a']}\n", pay_code);
        module(&ws, "ws_no_pay", "{'name': 'ws_no_pay', 'depends': ['lib_b']}\n", pay_code);
        // outside the tests, only a check of the optional module (or of a module that installs it,
        // or of what is used) guards: not a check of another module, nor a `try`
        // a field of an optional module in the tests: reported, but behind a check of the module
        module(&lib, "lib_x", "{'name': 'lib_x', 'depends': ['lib_a']}\n", "from odoo import fields, models\n\n\nclass X(models.Model):\n    _inherit = 'lib.a'\n\n    x_b = fields.Char()\n\n    @classmethod\n    def _names(cls):\n        return ['lib_x']\n");
        // an override chaining with super() to a method only an optional module defines (`html_editor`
        // and `http_routing`): without the dependency, the load order decides whether the override
        // runs at all, so it is reported; with it, not
        module(&ws, "ws_c", "{'name': 'ws_c', 'depends': ['lib_a']}\n", "from odoo import models\n\n\nclass C(models.Model):\n    _inherit = 'lib.a'\n\n    @classmethod\n    def _names(cls):\n        return ['mine', *super()._names()]\n");
        module(&ws, "ws_cx", "{'name': 'ws_cx', 'depends': ['lib_a', 'lib_x']}\n", "from odoo import models\n\n\nclass C(models.Model):\n    _inherit = 'lib.a'\n\n    @classmethod\n    def _names(cls):\n        return ['mine', *super()._names()]\n");
        module(&ws, "ws_t", "{'name': 'ws_t', 'depends': ['lib_a']}\n", "");
        write(&ws, "ws_t/tests/__init__.py", "from . import test_x\n");
        write(&ws, "ws_t/tests/test_x.py", "from unittest import skipIf, skipUnless\n\nfrom odoo.tests import common\n\nMODULES = ['lib_x']\n\n\nclass T(common.TransactionCase):\n\n    def test_unguarded(self):\n        self.env['lib.a'].create({'x_b': 'b'})\n\n    def test_guarded(self):\n        self.ensure_installed('lib_x')\n        self.env['lib.a'].create({'x_b': 'b'})\n\n    @skipUnless('lib_x' in MODULES, 'lib_x')\n    def test_skip_unless(self):\n        self.env['lib.a'].create({'x_b': 'b'})\n\n    @skipIf('lib_x' in MODULES, 'runs without lib_x')\n    def test_skip_if(self):\n        self.env['lib.a'].create({'x_b': 'b'})\n\n    @skipIf('lib_x' not in MODULES, 'lib_x')\n    def test_skip_if_not(self):\n        self.env['lib.a'].create({'x_b': 'b'})\n\n    def test_try_catching(self):\n        try:\n            self.env['lib.a'].create({'x_b': 'b'})\n        except ValueError:\n            pass\n\n    def test_try_not_catching(self):\n        try:\n            self.env['lib.a'].create({'x_b': 'b'})\n        except KeyError:\n            pass\n\n    def test_try_skip(self):\n        try:\n            self.env['lib.a']._fields['x_b']\n        except KeyError:\n            self.skipTest('lib_x')\n        self.env['lib.a'].create({'x_b': 'b'})\n\n    def test_try_skip_not_catching(self):\n        try:\n            self.env['lib.a']._fields['x_b']\n        except ValueError:\n            self.skipTest('lib_x')\n        self.env['lib.a'].create({'x_b': 'b'})\n");
        module(&ws, "ws_guarded", "{'name': 'ws_guarded', 'depends': ['lib_b']}\n", "from odoo import models\n\n\nclass G(models.Model):\n    _name = 'ws.g'\n    _description = 'g'\n\n    def f(self):\n        pay = self.env['ir.module.module']._get('lib_a_pay')\n        if pay.state == 'installed':\n            self.env['lib.pay']\n        if 'lib.pay' in self.env:\n            self.env['lib.pay']\n        if self.env['ir.module.module']._get('lib_b').state == 'installed':\n            self.env['lib.pay']\n        try:\n            self.env['lib.pay']\n        except KeyError:\n            pass\n\n    def g(self):\n        if 'lib.pay' not in self.env:\n            return\n        return self.env['lib.pay']\n\n    def h(self):\n        if 'lib.pay' in self.env:\n            return\n        return self.env['lib.pay']\n\n    def i(self):\n        if 'lib.pay' not in self.env:\n            self.env['lib.pay']\n        else:\n            self.env['lib.pay']\n\n    def j(self):\n        if self.env['ir.module.module'].search([('name', '=', 'lib_a_pay')]):\n            self.env['lib.pay']\n        if self.env['ir.module.module']._get('lib_a_pay').state == 'uninstalled':\n            self.env['lib.pay']\n        if not self.env['ir.module.module'].search_count([('name', '=', 'lib_a_pay'), ('state', '=', 'installed')]):\n            return\n        return self.env['lib.pay']\n\n    def k(self):\n        pay = self.env['ir.module.module']._get('lib_a_pay')\n        if pay.state != 'installed':\n            pay.button_immediate_install()\n        return self.env['lib.pay']\n");

        let (mut odoo, mut config) = crate::common::setup_server(true);
        config.set_string_list(ConfigKey::AddonsPaths, [lib.sanitize(), ws.sanitize()]);
        config.set_str(ConfigKey::ModulesScope, S!(scope));
        {
            let file_mgr = &mut odoo.file_mgr;
            let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
            file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
            file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
        }
        let mut session = crate::common::create_init_session_full(&mut odoo, config);
        let both = ws.join("ws_both").join("models.py").sanitize();
        let one = ws.join("ws_one").join("models.py").sanitize();
        let pay = ws.join("ws_pay").join("models.py").sanitize();
        let no_pay = ws.join("ws_no_pay").join("models.py").sanitize();
        let guarded = ws.join("ws_guarded").join("models.py").sanitize();
        let test_x = ws.join("ws_t").join("tests").join("test_x.py").sanitize();
        let ws_c = ws.join("ws_c").join("models.py").sanitize();
        let ws_cx = ws.join("ws_cx").join("models.py").sanitize();
        let published = crate::common::get_diagnostics_for_paths(&mut session, &[both.clone(), one.clone(), pay.clone(), no_pay.clone(), guarded.clone(), test_x.clone(), ws_c.clone(), ws_cx.clone()]);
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
        assert_eq!(codes(&pay), [], "lib_pay is installed with lib_a, as a dependency of lib_a_pay ({scope})");
        assert_eq!(codes(&no_pay), [(8, S!("OLS03001"))], "but not with lib_b ({scope})");
        assert_eq!(codes(&guarded), [(14, S!("OLS03001")), (16, S!("OLS03001")), (28, S!("OLS03001")), (32, S!("OLS03001")), (38, S!("OLS03001")), (40, S!("OLS03001"))], "behind a check of lib_b, a try outside the tests, a check that is false, a module listed but not installed ({scope})");
        assert_eq!(codes(&test_x), [(10, S!("OLS03014")), (22, S!("OLS03014")), (36, S!("OLS03014")), (52, S!("OLS03014"))], "a field of lib_x: not guarded, skipped when lib_x is there, an except not catching the ValueError of Odoo ({scope})");
        assert_eq!(codes(&ws_c), [(8, S!("OLS03028"))], "super() to a method of lib_x, not a dependency ({scope})");
        assert_eq!(codes(&ws_cx), [], "with the dependency ({scope})");
    }
}

/// A tuple triggers an `auto_install` as a list does, and an empty `countries` restricts nothing.
#[test]
fn test_auto_install_manifest_forms() {
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        let model = |name: &str| {
            format!("from odoo import models\n\n\nclass M(models.Model):\n    _name = '{name}'\n    \
                _description = '{name}'\n")
        };
        module(&lib, "lib_a", "{'name': 'lib_a', 'depends': ['base']}\n", &model("lib.a"));
        module(&lib, "lib_t", "{'name': 'lib_t', 'depends': ['base']}\n", &model("lib.t"));
        let tuple = "{'name': 'lib_t_auto', 'depends': ['lib_a', 'lib_t'], 'auto_install': ('lib_a',)}\n";
        module(&lib, "lib_t_auto", tuple, "");
        module(&lib, "lib_c", "{'name': 'lib_c', 'depends': ['base']}\n", &model("lib.c"));
        let no_countries = "{'name': 'lib_c_auto', 'depends': ['lib_a', 'lib_c'], 'auto_install': ['lib_a'], \
            'countries': []}\n";
        module(&lib, "lib_c_auto", no_countries, "");
        let user = "from odoo import models\n\n\nclass U(models.Model):\n    _inherit = 'lib.a'\n\n    \
            def f(self):\n        self.env['lib.t']\n        return self.env['lib.c']\n";
        module(&ws, "ws_forms", "{'name': 'ws_forms', 'depends': ['lib_a']}\n", user);
        let (mut odoo, mut config) = crate::common::setup_server(true);
        config.set_string_list(ConfigKey::AddonsPaths, [lib.sanitize(), ws.sanitize()]);
        config.set_str(ConfigKey::ModulesScope, S!(scope));
        {
            let file_mgr = &mut odoo.file_mgr;
            let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
            file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
            file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
        }
        let mut session = crate::common::create_init_session_full(&mut odoo, config);
        let models = ws.join("ws_forms").join("models.py").sanitize();
        let published = crate::common::get_diagnostics_for_paths(&mut session, std::slice::from_ref(&models));
        let found: Vec<u32> = published.get(&models).into_iter().flatten().map(|d| d.range.start.line + 1).collect();
        assert_eq!(found, Vec::<u32>::new(), "lib_t and lib_c are installed with lib_a ({scope})");
    }
}

/// An override in an `auto_install` module is installed with the module it extends, but comes after it: the two
/// definitions do not override each other, and a call with arguments neither takes is reported. The XML id
/// `model_<name>` exists for a model that exists only.
#[test]
fn test_auto_install_override_and_model_ids() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    module(&lib, "lib_m", "{'name': 'lib_m', 'depends': ['base']}\n",
        "from odoo import models\n\n\nclass M(models.Model):\n    _name = 'lib.m'\n    _description = 'm'\n\n    def hook(self):\n        return True\n");
    module(&lib, "lib_m_auto", "{'name': 'lib_m_auto', 'depends': ['lib_m'], 'auto_install': True}\n",
        "from odoo import models\n\n\nclass M(models.Model):\n    _inherit = 'lib.m'\n\n    def hook(self):\n        return super().hook()\n");
    module(&ws, "ws_call", "{'name': 'ws_call', 'depends': ['lib_m'], 'data': ['data.xml']}\n",
        "from odoo import models\n\n\nclass C(models.Model):\n    _inherit = 'lib.m'\n\n    def f(self):\n        self.hook()\n        return self.hook(1, 2)\n");
    write(&ws, "ws_call/data.xml", "<odoo>\n    <record id=\"access_known\" model=\"ir.model.fields\">\n        <field name=\"name\">known</field>\n        <field name=\"model_id\" ref=\"lib_m.model_lib_m\"/>\n    </record>\n    <record id=\"access_unknown\" model=\"ir.model.fields\">\n        <field name=\"name\">unknown</field>\n        <field name=\"model_id\" ref=\"lib_m.model_lib_nothing\"/>\n    </record>\n</odoo>\n");
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [lib.sanitize(), ws.sanitize()]);
    {
        let file_mgr = &mut odoo.file_mgr;
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    }
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let (models, data) = (ws.join("ws_call").join("models.py").sanitize(), ws.join("ws_call").join("data.xml").sanitize());
    let published = crate::common::get_diagnostics_for_paths(&mut session, &[models.clone(), data.clone()]);
    let codes = |path: &String| -> Vec<(u32, String)> {
        let mut found: Vec<(u32, String)> = published.get(path).into_iter().flatten()
            .filter_map(|d| match &d.code { Some(NumberOrString::String(code)) => Some((d.range.start.line + 1, code.clone())), _ => None }).collect();
        found.sort();
        found
    };
    assert_eq!(codes(&models), [(9, S!("OLS01007"))], "neither definition takes two arguments");
    assert_eq!(codes(&data), [(8, S!("OLS05001"))], "no model lib.nothing");
}

/// A helper of the tests is guarded when all its calls are, whatever calls it (another helper, itself); a data path that
/// is a folder (`..`) is reported.
#[test]
fn test_guarded_helpers_and_folder_in_data() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    module(&lib, "lib_a", "{'name': 'lib_a', 'depends': ['base']}\n",
        "from odoo import fields, models\n\n\nclass M(models.Model):\n    _name = 'lib.a'\n    _description = 'a'\n\n    name = fields.Char()\n");
    module(&lib, "lib_x", "{'name': 'lib_x', 'depends': ['lib_a']}\n",
        "from odoo import fields, models\n\n\nclass X(models.Model):\n    _inherit = 'lib.a'\n\n    x_b = fields.Char()\n");
    module(&ws, "ws_t", "{'name': 'ws_t', 'depends': ['lib_a'], 'data': ['..']}\n", "");
    write(&ws, "ws_t/tests/__init__.py", "from . import test_x\n");
    let test_x = "from odoo.tests import common


class T(common.TransactionCase):

    def _guarded(self):
        self.env['lib.a'].create({'x_b': 'guarded'})

    def _through(self):
        self._guarded()

    def _recursive(self, depth):
        self.env['lib.a'].create({'x_b': 'recursive'})
        if depth:
            self._recursive(depth - 1)

    def _half(self):
        self.env['lib.a'].create({'x_b': 'half'})

    def _only_itself(self):
        self.env['lib.a'].create({'x_b': 'only itself'})
        self._only_itself()

    def test_guarded(self):
        self.ensure_installed('lib_x')
        self._through()
        self._recursive(3)
        self._half()

    def test_not_guarded(self):
        self._half()
";
    write(&ws, "ws_t/tests/test_x.py", test_x);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [lib.sanitize(), ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let tests = ws.join("ws_t/tests/test_x.py").sanitize();
    let manifest = ws.join("ws_t/__manifest__.py").sanitize();
    let published = crate::common::get_diagnostics_for_paths(&mut session, &[tests.clone(), manifest.clone()]);
    let reported: Vec<&str> = published[&tests].iter().map(|d| test_x.lines().nth(d.range.start.line as usize).unwrap().trim()).collect();
    assert_eq!(reported, ["self.env['lib.a'].create({'x_b': 'half'})", "self.env['lib.a'].create({'x_b': 'only itself'})"]);
    let codes: Vec<_> = published[&manifest].iter().map(|d| d.code.clone()).collect();
    assert_eq!(codes, [Some(NumberOrString::String(S!("OLS05050")))]);
}
