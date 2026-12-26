//! A condition that calls a method or a function which only returns a check of a field (`return 'x' in model._fields`)
//! guards what that check guards where it stands.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{DidChangeTextDocumentParams, DidOpenTextDocumentParams, NumberOrString, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::diagnostics::{DiagnosticCode, DiagnosticSetting};
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

const LIB_A: &str = "from odoo import api, fields, models


class A(models.Model):
    _name = 'lib.a'
    _description = 'a'

    name = fields.Char()

    @api.model
    def _uses(self):
        \"\"\" Whether lib_x is installed. \"\"\"
        return 'opt_field' in self.env['lib.a']._fields


class B(models.Model):
    _name = 'lib.b'
    _description = 'b'

    name = fields.Char()


class Tool(models.Model):
    _name = 'lib.tool'
    _description = 'tool'

    def _extended(self):
        return 'opt_field' in self.env['lib.a']._fields

    def _kept(self):
        return 'opt_field' in self.env['lib.a']._fields


class Mixin(models.AbstractModel):
    _name = 'lib.mixin'
    _description = 'mixin'

    def _of_mixin(self):
        return 'opt_field' in self.env['lib.a']._fields

    def _of_heir(self):
        return 'opt_field' in self.env['lib.a']._fields
";

const LIB_X: &str = "from odoo import fields, models


class X(models.Model):
    _name = 'lib.x'
    _description = 'x'


class A(models.Model):
    _inherit = 'lib.a'

    opt_field = fields.Char()


class B(models.Model):
    _inherit = 'lib.b'

    other_field = fields.Char()
";

/// Not in the dependencies of `ws_g`.
const LIB_Y: &str = "from odoo import fields, models


class B(models.Model):
    _inherit = 'lib.b'

    y_field = fields.Char()


class Tool(models.Model):
    _inherit = 'lib.tool'

    def _extended(self):
        return True


class Unrelated(models.Model):
    _name = 'lib.unrelated'
    _description = 'unrelated'

    def _kept(self):
        return True
";

/// `LIB_Y` with a class of `lib.tool` that has these parents.
fn with_parents(inherit: &str) -> String {
    format!("{LIB_Y}\n\nclass Linked(models.Model):\n    _name = 'lib.tool'\n    _inherit = {inherit}\n")
}

const HELPERS: &str = "from odoo import models


def uses_x():
    return 'opt_field' in models.Model._fields


def uses_in(model):
    return 'opt_field' in model._fields


class Doc(models.Model):
    _name = 'ws.doc'
    _description = 'doc'

    def _uses_opt(self):
        return 'opt_field' in self.env['lib.a']._fields


    def _uses_all(self):
        return True


class Heir(models.Model):
    _name = 'ws.heir'
    _inherit = ['lib.mixin']
    _description = 'heir'

    def _of_heir(self):
        return True
";

/// Every form of condition. `self._uses()` is replaced with the check itself for the same file with it in place.
const FORMS: &str = "from odoo import models


class G(models.Model):
    _inherit = 'lib.a'

    def m_if(self):
        if self._uses():
            return self.opt_field
        return self.opt_field  # OLS03028

    def m_elif(self):
        if self.name:
            return None
        elif self._uses():
            return self.opt_field
        return None

    def m_else(self):
        if not self._uses():
            return self.opt_field  # OLS03028
        else:
            return self.opt_field

    def m_while(self):
        while self._uses():
            return self.opt_field

    def m_and(self):
        return self._uses() and self.opt_field

    def m_and_wrong(self):
        return not self._uses() and self.opt_field  # OLS03028

    def m_or(self):
        return not self._uses() or self.opt_field

    def m_or_wrong(self):
        return self._uses() or self.opt_field  # OLS03028

    def m_weak_or(self):
        if self._uses() or self.name:
            return self.opt_field  # OLS03028

    def m_ternary(self):
        return self.opt_field if self._uses() else None

    def m_ternary_wrong(self):
        return None if self._uses() else self.opt_field  # OLS03028

    def m_ternary_condition(self):
        (self.name if self._uses() else False) and self.opt_field
        (self.name if self._uses() else None) and self.opt_field
        (1 if self._uses() else 0) and self.opt_field
        ('' if not self._uses() else self.name) and self.opt_field
        (self._uses() if self.name else False) and self.opt_field
        (self._uses() if self.name else self._uses()) and self.opt_field
        if not (self.name if self._uses() else True):
            self.opt_field
        if not (self.name if self._uses() else False):
            self.opt_field  # OLS03028
        (None if self.name else False) and self.opt_field  # OLS03028
        uses = True if self._uses() else False
        if uses:
            self.opt_field
        if not uses:
            return None
        return self.opt_field

    def m_early(self):
        if not self._uses():
            return None
        return self.opt_field

    def m_early_wrong(self):
        if self._uses():
            return None
        return self.opt_field  # OLS03028

    def m_continue(self):
        for record in self:
            if not self._uses():
                continue
            record.opt_field

    def m_assert(self):
        assert self._uses(), 'lib_x'
        return self.opt_field

    def m_assert_wrong(self):
        assert not self._uses()
        return self.opt_field  # OLS03028

    def m_variable(self):
        uses = self._uses()
        if uses:
            return self.opt_field
        return not uses and self.opt_field  # OLS03028

    def m_reassigned(self):
        uses = self._uses()
        uses = self.name
        return uses and self.opt_field  # OLS03028

    def m_walrus(self):
        if uses := self._uses():
            return self.opt_field, uses

    def m_bool(self):
        return bool(self._uses()) and self.opt_field

    def m_bool_wrong(self):
        return not bool(self._uses()) and self.opt_field  # OLS03028

    def m_lambda(self):
        return self.filtered(lambda m: self._uses() and m.opt_field)

    def m_lambda_variable(self):
        uses = self._uses()
        self.filtered(lambda m: m.name and uses and m.opt_field)
        return self.filtered(lambda m: m.name and (not uses or not m.opt_field))

    def m_comprehension(self):
        return [m.opt_field for m in self if self._uses()]

    def m_comprehension_variable(self):
        uses = self._uses()
        return {m.id: m.opt_field for m in self if m.name and uses}

    def m_compared(self):
        self._uses() is True and self.opt_field
        self._uses() == True and self.opt_field
        self._uses() is not False and self.opt_field
        True == self._uses() and self.opt_field
        uses = self._uses()
        if uses is True:
            self.opt_field
        if self._uses() is False:
            return None
        return self.opt_field

    def m_compared_wrong(self):
        self._uses() is False and self.opt_field  # OLS03028
        self._uses() == False and self.opt_field  # OLS03028
        self._uses() is not True and self.opt_field  # OLS03028
        (not self._uses()) is True and self.opt_field  # OLS03028
        return (not self._uses()) is False and self.opt_field

    def m_other_field(self):
        return self._uses() and self.env['lib.b'].search([]).other_field

    def m_other_module(self):
        return self._uses() and self.env['lib.b'].search([]).y_field  # OLS03028

    def m_model(self):
        self.env['lib.x']  # OLS03001
        return self._uses() and self.env['lib.x']

    def m_domain(self):
        self.search([('opt_field', '=', 1)])  # OLS03011
        return self._uses() and self.search([('opt_field', '=', 1)])

    def m_values(self):
        self.create({'opt_field': 1})  # OLS03014
        return self._uses() and self.create({'opt_field': 1})

    def m_sorted(self):
        self.sorted('opt_field')  # OLS03014
        return self._uses() and self.sorted('opt_field')

    def m_order(self):
        return self._uses() and self.search([], order='opt_field')  # OLS03014

    def m_xml_id(self):
        self.env.ref('lib_x.record')  # OLS05078
        return self._uses() and self.env.ref('lib_x.record')

    def m_receiver(self):
        return self.m_tool()._uses() and self.env['lib.x']  # OLS03001

    def m_tool(self):
        self._uses() and self.env['lib.x']
        return self.env['lib.a']
";

/// Which definitions are followed, and from which receivers.
const TARGETS: &str = "from odoo import api, models

from . import helpers
from .helpers import uses_in, uses_x
from odoo.addons import ws_g
import odoo
import odoo.addons.ws_g.helpers


def uses_here():
    return True


def uses_tried():
    return True


try:
    from .helpers import uses_x as uses_tried
except ImportError:
    pass


def uses_here():
    return 'opt_field' in models.Model._fields


if models:
    def uses_either():
        return 'opt_field' in models.Model._fields
else:
    def uses_either():
        return True


def logged(function):
    return lambda self: True


class Plain:
    def _of_plain(self):
        return 'opt_field' in models.Model._fields

    def _of_child(self):
        return 'opt_field' in models.Model._fields

    def use(self, records: 'T'):
        self._of_child() and records.opt_field  # OLS03028
        return self._of_plain() and records.opt_field


class Child(Plain):
    def _of_child(self):
        return True


class T(models.Model):
    _inherit = 'lib.a'

    def _lacks(self):
        return 'opt_field' not in self._fields

    def _lacks_not(self):
        return not 'opt_field' in self._fields

    @staticmethod
    def _of_static():
        return 'opt_field' in models.Model._fields

    @classmethod
    def _of_class(cls):
        return 'opt_field' in cls._fields

    def _uses_y(self):
        return 'y_field' in self.env['lib.b']._fields

    def _with_parameter(self, flag=False):
        return 'opt_field' in self._fields

    def _with_keyword(self, *, flag=False):
        return 'opt_field' in self._fields

    def _with_arguments(self, *args, **kwargs):
        return 'opt_field' in self._fields

    def _with_statements(self):
        self.ensure_one()
        return 'opt_field' in self._fields

    @api.depends('name')
    def _depends(self):
        return 'opt_field' in self._fields

    @logged
    def _decorated(self):
        return 'opt_field' in self._fields

    @property
    def _of_property(self):
        return 'opt_field' in self._fields

    async def _awaited(self):
        return 'opt_field' in self._fields

    def _names(self):
        return 'opt_field'

    def _either(self):
        return 'opt_field' in self._fields or self.name

    def _name_in_fields(self):
        return field in self._fields

    def _ping(self):
        return self._pong()

    def _pong(self):
        return self._ping()

    def _overridden(self):
        return 'opt_field' in self._fields

    def t_followed(self):
        self.env['ws.doc']._uses_opt() and self.opt_field
        self.sudo()._uses() and self.opt_field
        uses_x() and self.opt_field
        uses_here() and self.opt_field
        helpers.uses_x() and self.opt_field
        ws_g.helpers.uses_x() and self.opt_field
        odoo.addons.ws_g.helpers.uses_x() and self.opt_field
        uses_tried() and self.opt_field  # OLS03028
        self._of_static() and self.opt_field
        self._of_class() and self.opt_field
        for record in self:
            record._uses() and record.opt_field
        docs = self.env['ws.doc'].search([])
        if docs._uses_opt():
            self.opt_field
        self.filtered(lambda m: m._uses() and m.opt_field)
        return [m.opt_field for m in self if m._uses()]

    def t_negated(self):
        self._lacks() or self.opt_field
        self._lacks_not() or self.opt_field
        self._lacks() is False and self.opt_field
        self._lacks() is True and self.opt_field  # OLS03028
        if self._lacks():
            return self.opt_field  # OLS03028
        return self.opt_field

    def t_of_other_module(self):
        return self._uses_y() and self.opt_field  # OLS03028

    # it holds also without the field
    def t_ternary_condition(self):
        (False if self._uses() else self.name) and self.opt_field  # OLS03028
        (self.name if not self._uses() else False) and self.opt_field  # OLS03028
        (True if self._uses() else self.name) and self.opt_field  # OLS03028
        (self.name if self.name else self._uses()) and self.opt_field  # OLS03028
        (False if self._uses() else self.name) or self.opt_field  # OLS03028
        any([self._uses(), self.name]) and self.opt_field  # OLS03028

    def t_not_a_check(self):
        uses_in(self) and self.opt_field  # OLS03028
        self._with_parameter() and self.opt_field  # OLS03028
        self._with_keyword() and self.opt_field  # OLS03028
        self._with_arguments() and self.opt_field  # OLS03028
        self._with_statements() and self.opt_field  # OLS03028
        self._depends() and self.opt_field  # OLS03028
        self._decorated() and self.opt_field  # OLS03028
        self._of_property and self.opt_field  # OLS03028
        self._awaited() and self.opt_field  # OLS03028
        self._names() and self.opt_field  # OLS03028
        self._either() and self.opt_field  # OLS03028
        self._ping() and self.opt_field  # OLS03028
        self._uses and self.opt_field  # OLS03028
        self._uses() is None and self.opt_field  # OLS03028
        self._uses() is not None and self.opt_field  # OLS03028

    def t_name_of_here(self):
        field = 'opt_field'
        self._name_in_fields() and self.opt_field  # OLS03028
        return field

    def t_several_definitions(self):
        uses_either() and self.opt_field  # OLS03028
        self._overridden() and self.opt_field  # OLS03028
        self.env['lib.tool']._extended() and self.opt_field  # OLS03028
        self.env['lib.mixin']._of_heir() and self.opt_field  # OLS03028
        self.env['lib.mixin']._of_mixin() and self.opt_field
        return self.env['lib.tool']._kept() and self.opt_field

    def t_unknown(self, thing):
        return thing._uses() and self.opt_field  # OLS03028


class Again(models.Model):
    _inherit = 'lib.a'

    def _overridden(self):
        return True
";

/// A field no module declares (Enterprise): told only with a module index.
const UNKNOWN: &str = "from odoo import models


class Unknown(models.Model):
    _inherit = 'lib.a'

    def _uses_unknown(self):
        return 'enterprise_field' in self.env['lib.a']._fields

    def u_unknown(self):
        self.create({'enterprise_field': 1})  # OLS03014
        self._uses() and self.create({'enterprise_field': 1})  # OLS03014
        return self._uses_unknown() and self.create({'enterprise_field': 1})

    def u_model(self):
        self.env['enterprise.model']  # OLS03002
        self._uses() and self.env['enterprise.model']  # OLS03002
        return self._uses_unknown() and self.env['enterprise.model']

    def u_sorted(self):
        self.sorted('enterprise_field')  # OLS03014
        return self._uses_unknown() and self.sorted('enterprise_field')

    def u_xml_id(self):
        self.env.ref('enterprise_mod.record')  # OLS05003
        return self._uses_unknown() and self.env.ref('enterprise_mod.record')
";

/// In a file that has the name in no string, which alone keeps OLS03034 silent.
const UNKNOWN_MEMBER: &str = "from odoo import models


class UnknownMember(models.Model):
    _inherit = 'lib.a'

    def u_member(self):
        self.enterprise_field  # OLS03034
        self._uses() and self.enterprise_field  # OLS03034
        return self._uses_unknown() and self.enterprise_field
";

/// The receiver of a check in `setUp` is behind the checks of `setUp`, this one included: asking what the check calls
/// asks for the guards of its receiver, and so on.
const TEST_CASE: &str = "from odoo.tests import common


class TestG(common.TransactionCase):

    def setUp(self):
        super().setUp()
        record = self.env['lib.b'].search([])
        if not record.other_field._uses():  # OLS03028
            self.skipTest('other_field')
        self.env['lib.a'].search([]).opt_field  # OLS03028

    def test_g(self):
        if not self.env['ws.doc']._uses_opt():
            self.skipTest('lib_x')
        self.env['lib.a'].search([]).opt_field
";

/// The helpers of the tests of a module: what is checked before their calls guards them, also in another file.
const TEST_COMMON: &str = "from odoo.tests import common


class Common(common.TransactionCase):

    def _by_built(self):
        self.env['lib.x']  # OLS03001

    def test_built(self):
        if not self._tool()._uses():
            self.skipTest('lib_x')
        self._by_built()

    # what a method gives is not followed, but it is built when the guards of `_by_built` ask for the receiver above: its
    # own guards are followed all the same
    def _tool(self):
        self.env['lib.a']._uses() and self.env['lib.x']
        return self.env['lib.a']

    def _by_method(self):
        self.env['lib.a'].search([]).opt_field

    def _by_place(self):
        self.env['lib.a'].search([]).opt_field

    def _by_variable(self):
        self.env['lib.x']

    def _by_helper(self):
        self._inner()

    def _inner(self):
        self.env['lib.a'].search([]).opt_field

    def _loops(self):
        self._loops_too()
        self.env['lib.a'].search([]).opt_field

    def _loops_too(self):
        self._loops()

    def _once_without(self):
        self.env['lib.a'].search([]).opt_field  # OLS03028

    def _wrong(self):
        self.env['lib.a'].search([]).opt_field  # OLS03028

    def _overridden(self):
        self.env['lib.a'].search([]).opt_field  # OLS03028

    def _other_module(self):
        self.env['lib.b'].search([]).y_field  # OLS03028

    def _same_place(self):
        self.env['lib.a'].search([]).opt_field  # OLS03028

    def _only_loops(self):
        self._only_loops_too()
        self.env['lib.a'].search([]).opt_field  # OLS03028

    def _only_loops_too(self):
        self._only_loops()

    def test_here(self):
        if not self.env['lib.a']._uses():
            self.skipTest('lib_x')
        self._here()

    def _here(self):
        self.env['lib.a'].search([]).opt_field
";

const TEST_HELPERS: &str = "from .common import Common


class TestHelpers(Common):

    def test_method(self):
        if not self.env['lib.a']._uses():
            self.skipTest('lib_x')
        self._by_method()
        self._by_helper()
        self._loops()
        self._once_without()
        self._other_module()

    def test_place(self):
        if 'opt_field' not in self.env['lib.a']._fields:
            self.skipTest('lib_x')
        self._by_place()

    def test_variable(self):
        tool = self.env['lib.a']
        if not tool._uses():
            self.skipTest('lib_x')
        self._by_variable()

    def test_without(self):
        self._once_without()

    def test_wrong(self):
        if self.env['lib.a']._uses():
            self.skipTest('lib_x')
        self._wrong()

    def test_overridden(self):
        if not self.env['lib.tool']._extended():
            self.skipTest('lib_x')
        self._overridden()
";

/// Two files that differ only in the method called, at the same place.
const TEST_SAME_PLACE: &str = "from .common import Common


class TestSamePlace(Common):

    def test_same_place(self):
        if not self.env['ws.doc']._uses_opt():
            self.skipTest('lib_x')
        self._same_place()
";

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn module(root: &Path, name: &str, depends: &str, files: &[(&str, &str)]) {
    write(root, &format!("{name}/__manifest__.py"), &format!("{{'name': '{name}', 'depends': ['{depends}']}}\n"));
    let imports: String = files.iter().map(|(file, _)| format!("from . import {file}\n")).collect();
    write(root, &format!("{name}/__init__.py"), &imports);
    for (file, content) in files {
        write(root, &format!("{name}/{file}.py"), content);
    }
}

fn libraries(root: &Path) {
    module(root, "lib_a", "base", &[("models", LIB_A)]);
    module(root, "lib_x", "lib_a", &[("models", LIB_X)]);
    write(root, "lib_x/__manifest__.py", "{'name': 'lib_x', 'depends': ['lib_a'], 'data': ['data.xml']}\n");
    write(root, "lib_x/data.xml", "<odoo><record id=\"record\" model=\"lib.x\"/></odoo>\n");
    module(root, "lib_y", "lib_a", &[("models", LIB_Y)]);
}

fn server(root: &Path, scope: &str) -> (SyncOdoo, ConfigEntry) {
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [lib.sanitize(), ws.sanitize()]);
    config.set_str(ConfigKey::ModulesScope, S!(scope));
    // disabled by default
    config.set_diagnostic_setting(DiagnosticCode::OLS03034, DiagnosticSetting::Warning);
    let file_mgr = &mut odoo.file_mgr;
    let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
    file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
    file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    (odoo, config)
}

/// The lines of the diagnostics of the guards of `file`, with their text.
fn reported(session: &SessionInfo, file: &Path) -> Vec<String> {
    let text = fs::read_to_string(file).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    let info = session.file_mgr().get_file_info(&file.sanitize()).expect("the file is read");
    let (_, diagnostics, _) = FileInfo::lsp_diagnostics(session, info).unwrap();
    let mut found: Vec<(u32, String)> = diagnostics.into_iter().filter_map(|d| match d.code {
        Some(NumberOrString::String(code)) if code.starts_with("OLS03") || code.starts_with("OLS050") => Some((d.range.start.line, code)),
        _ => None,
    }).collect();
    // 17.0 declares `_fields` in no class: OLS03034, enabled here, reports it, with or without a check
    found.retain(|(line, code)| code != "OLS03034" || !lines[*line as usize].contains("._fields"));
    found.sort();
    found.into_iter().map(|(line, code)| format!("{} {code}: {}", line + 1, lines[line as usize].trim())).collect()
}

/// The lines of `text` that end with a comment of a code.
fn expected(text: &str) -> Vec<String> {
    text.lines().enumerate()
        .filter_map(|(line, text)| text.rsplit_once("  # OLS").map(|(_, code)| format!("{} OLS{code}: {}", line + 1, text.trim())))
        .collect()
}

#[test]
fn test_guard_methods() {
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        let in_place = FORMS.replace("self._uses()", "('opt_field' in self.env['lib.a']._fields)").replace("def m_", "def p_").replace("self.m_", "self.p_");
        module(&ws, "ws_g", "lib_a", &[("helpers", HELPERS), ("forms", FORMS), ("in_place", &in_place), ("targets", TARGETS), ("unknown", UNKNOWN), ("unknown_member", UNKNOWN_MEMBER)]);
        let tests = [
            ("tests/test_g.py", TEST_CASE.to_string()),
            ("tests/common.py", TEST_COMMON.to_string()),
            ("tests/test_helpers.py", TEST_HELPERS.to_string()),
            ("tests/test_one.py", TEST_SAME_PLACE.to_string()),
            ("tests/test_two.py", TEST_SAME_PLACE.replace("_uses_opt", "_uses_all")),
        ];
        write(&ws, "ws_g/tests/__init__.py", "from . import common, test_g, test_helpers, test_one, test_two\n");
        for (file, content) in &tests {
            write(&ws, &format!("ws_g/{file}"), content);
        }
        let (mut odoo, config) = server(&root, scope);
        let session = crate::common::create_init_session_full(&mut odoo, config);
        let files = [("in_place.py", in_place.as_str()), ("forms.py", FORMS), ("targets.py", TARGETS)];
        for (file, content) in files.into_iter().chain(tests.iter().map(|(file, content)| (*file, content.as_str()))) {
            assert_reported(&reported(&session, &ws.join("ws_g").join(file)), &expected(content), &format!("{file} ({scope})"));
        }
        if session.sync_odoo.module_index.is_some() {
            for (file, content) in [("unknown.py", UNKNOWN), ("unknown_member.py", UNKNOWN_MEMBER)] {
                assert_reported(&reported(&session, &ws.join("ws_g").join(file)), &expected(content), &format!("{file} ({scope})"));
            }
        }
    }
}

/// The override of a module that nothing else asks for: it is loaded, and the answer is that of `"all"`.
#[test]
fn test_guard_method_overridden_in_an_unloaded_module() {
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        let user = "from odoo import models


class U(models.Model):
    _inherit = 'lib.a'

    def use(self):
        self.env['lib.tool']._kept() and self.opt_field
        return self.env['lib.tool']._extended() and self.opt_field  # OLS03028
";
        module(&ws, "ws_g", "lib_a", &[("user", user)]);
        let (mut odoo, config) = server(&root, scope);
        let session = crate::common::create_init_session_full(&mut odoo, config);
        assert_reported(&reported(&session, &ws.join("ws_g").join("user.py")), &expected(user), scope);
    }
}

fn assert_reported(found: &[String], expected: &[String], what: &str) {
    let missing: Vec<_> = expected.iter().filter(|line| !found.contains(line)).collect();
    let unexpected: Vec<_> = found.iter().filter(|line| !expected.contains(line)).collect();
    assert!(missing.is_empty() && unexpected.is_empty(), "{what}: not reported {missing:#?}, reported {unexpected:#?}");
}

/// The answer depends on the text of the method, in another file: the file of the condition follows its edits.
#[test]
fn test_guard_method_after_an_edit() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    libraries(&lib);
    let check = |body: &str| format!("from odoo import models\n\n\nclass Doc(models.Model):\n    _name = 'ws.doc'\n    _description = 'doc'\n\n    \
        def _uses_opt(self):\n        {body}\n\n\ndef uses_x():\n    {}\n", body.replace("self.env['lib.a']", "models.Model"));
    let extension = |members: &str| format!("from odoo import models\n\n\nclass More(models.Model):\n    _inherit = 'ws.doc'\n{members}");
    let plain = |body: &str| format!("from odoo import models\n\n\nclass Plain:\n    def _of_plain(self):\n        {body}\n");
    let user = "from odoo import models\n\nfrom .child import Child\nfrom .helpers import uses_x\n\n\nclass U(models.Model):\n    _inherit = 'lib.a'\n\n    \
        def by_method(self):\n        return self.env['ws.doc']._uses_opt() and self.opt_field\n\n    \
        def by_function(self):\n        return uses_x() and self.opt_field\n\n    \
        def by_inherited(self, child: Child):\n        return child._of_plain() and self.opt_field\n";
    let good = check("return 'opt_field' in self.env['lib.a']._fields");
    let good_plain = plain("return 'opt_field' in models.Model._fields");
    let child = "from .plain import Plain\n\n\nclass Child(Plain):\n    pass\n";
    module(&ws, "ws_g", "lib_a", &[("user", user), ("helpers", &good), ("more", &extension("")), ("plain", &good_plain), ("child", child)]);
    let (mut odoo, config) = server(&root, "all");
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let module = ws.join("ws_g");
    let path = module.join("user.py");
    let both = [S!("11 OLS03028: return self.env['ws.doc']._uses_opt() and self.opt_field"), S!("14 OLS03028: return uses_x() and self.opt_field")];
    assert_eq!(reported(&session, &path), Vec::<String>::new(), "at start");

    for file in ["helpers.py", "more.py", "plain.py"] {
        let uri = FileMgr::pathname2uri(&module.join(file).sanitize());
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri, language_id: S!("python"), version: 1, text: fs::read_to_string(module.join(file)).unwrap() },
        });
    }
    let mut version = 1;
    let mut change = |session: &mut SessionInfo, file: &str, text: String| {
        version += 1;
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&module.join(file).sanitize()), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text }],
        });
    };
    for wrong in ["return 'name' in self.env['lib.a']._fields", "return 'opt_field' not in self.env['lib.a']._fields", "return True"] {
        change(&mut session, "helpers.py", check(wrong));
        assert_eq!(reported(&session, &path), both, "{wrong}");
        change(&mut session, "helpers.py", good.clone());
        assert_eq!(reported(&session, &path), Vec::<String>::new(), "a check again after {wrong}");
    }
    change(&mut session, "plain.py", plain("return True"));
    assert_eq!(reported(&session, &path), [S!("17 OLS03028: return child._of_plain() and self.opt_field")], "of a base class");
    change(&mut session, "plain.py", good_plain.clone());
    assert_eq!(reported(&session, &path), Vec::<String>::new(), "of a base class, a check again");
    change(&mut session, "more.py", extension("\n    def _uses_opt(self):\n        return True\n"));
    assert_eq!(reported(&session, &path), both[..1], "overridden");
    change(&mut session, "more.py", extension(""));
    assert_eq!(reported(&session, &path), Vec::<String>::new(), "not overridden anymore");
}

/// The methods of `lib_c` are overridden by an heir of their model or their class, which only modules that nothing else
/// asks for declare: each is loaded, and the answer is that of `"all"`.
#[test]
fn test_guard_method_overridden_by_an_unloaded_heir() {
    let check = "        return 'opt_field' in self.env['lib.a']._fields\n";
    let methods = |names: &[&str]| names.iter().map(|name| format!("\n    def {name}(self):\n{check}")).collect::<String>();
    let declared = format!("from odoo import models


class Parent(models.AbstractModel):
    _name = 'lib.parent'
    _description = 'parent'
{}

class Kid(models.Model):
    _name = 'lib.kid'
    _inherit = ['lib.parent']
    _description = 'kid'


class Solo(models.Model):
    _name = 'lib.solo'
    _description = 'solo'


class Lone(models.Model):
    _name = 'lib.lone'
    _description = 'lone'

    def _linked(self):
        return True


class Everywhere(models.AbstractModel):
    _inherit = 'base'
{}

class Free:
    env = {{}}
{}",
        methods(&["_of_heir", "_of_new_heir", "_of_grandkid", "_of_two", "_linked", "_unrelated", "_delegated"]),
        methods(&["_of_base", "_of_base_kept"]),
        methods(&["_of_subclass", "_of_far_subclass", "_free_kept"]));
    let model = |attributes: &str, method: &str| {
        let method = if method.is_empty() { S!("") } else { format!("\n    def {method}(self):\n        return True\n") };
        format!("from odoo import fields, models\n\n\nclass M(models.Model):\n    {attributes}\n    _description = 'm'\n{method}")
    };
    let user = "from odoo import models
from odoo.addons.lib_c.models import Free


class U(models.Model):
    _inherit = 'lib.a'

    def of_models(self):
        self.env['lib.kid']._of_heir() and self.opt_field  # OLS03028
        self.env['lib.parent']._of_new_heir() and self.opt_field  # OLS03028
        self.env['lib.kid']._of_grandkid() and self.opt_field  # OLS03028
        self.env['lib.parent']._of_two() and self.opt_field  # OLS03028
        self.env['lib.parent']._linked() and self.opt_field  # OLS03028
        self.env['lib.kid']._unrelated() and self.opt_field
        self.env['lib.parent']._delegated() and self.opt_field
        self.env['lib.kid']._of_base() and self.opt_field  # OLS03028
        return self.env['lib.kid']._of_base_kept() and self.opt_field

    def of_class(self, free: Free):
        free._of_subclass() and self.opt_field  # OLS03028
        free._of_far_subclass() and self.opt_field  # OLS03028
        return free._free_kept() and self.opt_field
";
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        module(&lib, "lib_c", "lib_a", &[("models", &declared)]);
        for (name, content) in [
            ("z_heir", model("_inherit = 'lib.kid'", "_of_heir")),
            ("z_new_heir", model("_name = 'lib.new'\n    _inherit = ['lib.parent']", "_of_new_heir")),
            ("z_grandkid", model("_name = 'lib.grandkid'\n    _inherit = 'lib.kid'", "_of_grandkid")),
            // the class that makes lib.solo an heir, and the one that overrides, know nothing of each other
            ("z_link", model("_inherit = ['lib.solo', 'lib.parent']", "")),
            ("z_solo", model("_inherit = 'lib.solo'", "_of_two")),
            ("z_lone", model("_inherit = ['lib.lone', 'lib.parent']", "")),
            ("z_unrelated", model("_name = 'lib.nothing'", "_unrelated")),
            // the methods of the parent are not those of the model
            ("z_delegated", model("_name = 'lib.delegated'\n    _inherits = {'lib.kid': 'kid_id'}\n    kid_id = fields.Many2one('lib.kid')", "_delegated")),
            ("z_base", model("_name = 'lib.any'", "_of_base")),
            ("z_free", S!("from odoo.addons.lib_c.models import Free\n\n\nclass Sub(Free):\n    def _of_subclass(self):\n        return True\n")),
            ("z_mid", S!("from odoo.addons.lib_c.models import Free\n\n\nclass Mid(Free):\n    pass\n")),
            ("z_far", S!("from odoo.addons.z_mid.models import Mid\n\n\nclass Far(Mid):\n    def _of_far_subclass(self):\n        return True\n")),
            ("z_free_word", S!("class Other:\n    def _free_kept(self):\n        return True\n")),
        ] {
            module(&lib, name, if name == "z_far" { "z_mid" } else { "lib_c" }, &[("models", &content)]);
        }
        module(&ws, "ws_g", "lib_c", &[("user", user)]);
        let (mut odoo, config) = server(&root, scope);
        let session = crate::common::create_init_session_full(&mut odoo, config);
        assert_reported(&reported(&session, &ws.join("ws_g").join("user.py")), &expected(user), scope);
        for name in ["z_unrelated", "z_free_word"] {
            assert_eq!(session.sync_odoo.modules.contains_key(name), scope == "all", "{name} overrides nothing ({scope})");
        }
    }
}

/// A model class of a case: its model (the name is that of the case), its `_inherit`, and what its `_m` returns.
type CaseClass = (&'static str, &'static [&'static str], &'static str);

const CHECK: &str = "'opt_field' in self.env['lib.a']._fields";

/// What the case is, whether the call of `_m` is reported, the model it is called on, and the classes: of `lib_c`, a
/// dependency of the caller, of a module that depends on it, and of another one.
type Case = (&'static str, bool, &'static str, &'static [CaseClass], &'static [CaseClass], &'static [CaseClass]);

const PUT_FIRST: &[Case] = &[
    ("first", true, "tool", &[("tool", &[], CHECK), ("mix", &[], "True")], &[("tool", &["mix", "tool"], "")], &[]),
    ("after", false, "tool", &[("tool", &[], CHECK), ("mix", &[], "True")], &[("tool", &["tool", "mix"], "")], &[]),
    ("without_the_method", false, "tool", &[("tool", &[], CHECK), ("mix", &[], "")], &[("tool", &["mix", "tool"], "")], &[]),
    ("two_hops", true, "tool", &[("tool", &[], CHECK), ("root", &[], "True"), ("mix", &["root"], "")], &[("tool", &["mix", "tool"], "")], &[]),
    ("added_to_the_parent", true, "tool", &[("tool", &[], CHECK), ("mix", &[], "")], &[("tool", &["mix", "tool"], "")], &[("mix", &["mix"], "True")]),
    // the class of the method inherits the parent itself: it comes after this class, also when it is put first again
    ("own_parent", false, "tool", &[("mix", &[], ""), ("tool", &["mix"], CHECK)], &[("tool", &["mix", "tool"], "")], &[("mix", &["mix"], "True")]),
    ("heir", true, "tool", &[("tool", &[], CHECK), ("mix", &[], "True")], &[("kid", &["mix", "tool"], "")], &[]),
    ("heir_after", false, "tool", &[("tool", &[], CHECK), ("mix", &[], "True")], &[("kid", &["tool", "mix"], "")], &[]),
    ("of_an_heir", true, "kid", &[("tool", &[], CHECK), ("mix", &[], "True"), ("kid", &["tool"], "")], &[("kid", &["mix", "kid"], "")], &[]),
    ("of_an_heir_after", false, "kid", &[("tool", &[], CHECK), ("mix", &[], "True"), ("kid", &["tool"], "")], &[("kid", &["kid", "mix"], "")], &[]),
    ("between_heirs", true, "tool", &[("tool", &[], CHECK), ("mix", &[], "True"), ("a", &["tool"], ""), ("b", &["tool"], "")], &[("kid", &["a", "mix", "b"], "")], &[]),
    ("after_heirs", false, "tool", &[("tool", &[], CHECK), ("mix", &[], "True"), ("a", &["tool"], ""), ("b", &["tool"], "")], &[("kid", &["a", "b", "mix"], "")], &[]),
    ("unrelated", false, "tool", &[("tool", &[], CHECK)], &[("mix", &[], "True"), ("other", &["mix"], "")], &[]),
    // the `_inherit` to the model of the check is on another class than the one that puts the parent first
    ("linked_apart", true, "tool", &[("tool", &[], CHECK), ("mix", &[], "True"), ("kid", &["tool"], "")], &[("kid", &["mix", "kid"], "")], &[]),
    ("far_heir", true, "tool", &[("tool", &[], CHECK), ("mix", &[], "True"), ("a", &["tool"], ""), ("a", &["a"], ""), ("b", &["a"], "")], &[("kid", &["mix", "b"], "")], &[]),
    ("in_a_circle", true, "tool", &[("tool", &[], CHECK)], &[("mix", &["kid"], "True"), ("kid", &["mix", "tool"], "")], &[]),
    // a parent named again goes after the parents that the other classes of the model name
    ("named_again", true, "tool", &[("tool", &[], CHECK), ("mix", &[], "True"), ("kid", &["tool", "mix"], "")], &[("kid", &["kid", "tool"], "")], &[]),
    ("named_later", true, "tool", &[("tool", &[], CHECK), ("mix", &[], "True"), ("kid", &["mix"], "")], &[("kid", &["kid", "tool"], "")], &[]),
    ("named_again_alone", false, "tool", &[("tool", &[], CHECK), ("mix", &[], ""), ("kid", &["tool", "mix"], "")], &[("kid", &["kid", "tool"], "")], &[]),
    // the check is itself another definition of a method of a parent
    ("over_parent", false, "tool", &[("mix", &[], "True"), ("tool", &["mix"], CHECK)], &[("other", &["mix"], "True")], &[]),
    ("over_parent_of_heir", false, "kid", &[("mix", &[], "True"), ("tool", &["mix"], CHECK), ("kid", &["tool"], "")], &[], &[]),
    ("over_parent_extended", true, "tool", &[("mix", &[], "True"), ("tool", &["mix"], CHECK)], &[("tool", &["tool"], "True")], &[]),
    ("over_parent_put_first", true, "tool", &[("mix", &[], "True"), ("tool", &["mix"], CHECK), ("new", &[], "True")], &[("kid", &["new", "tool"], "")], &[]),
    ("over_check", true, "tool", &[("mix", &[], CHECK), ("tool", &["mix"], "True")], &[], &[]),
    ("parent_of_check", true, "mix", &[("mix", &[], "True"), ("tool", &["mix"], CHECK)], &[], &[]),
    ("diamond", false, "kid", &[("root", &[], "True"), ("a", &["root"], ""), ("b", &["root"], CHECK), ("kid", &["a", "b"], "")], &[], &[]),
    ("depth_first", true, "kid", &[("root", &[], "True"), ("a", &["root"], ""), ("b", &[], CHECK), ("kid", &["a", "b"], "")], &[], &[]),
    ("second_parent", true, "tool", &[("mix", &[], "True"), ("other", &[], CHECK), ("tool", &["mix"], ""), ("tool", &["tool", "other"], "")], &[], &[]),
    // the module of the check may be installed without the one that adds it
    ("not_a_dependency", true, "tool", &[("mix", &[], "True"), ("tool", &["mix"], "")], &[("tool", &["tool"], CHECK)], &[]),
];

/// A class outside the dependencies puts another parent before the one of the check: the method of that parent runs,
/// though neither of the two defines it again.
#[test]
fn test_guard_method_overridden_by_a_parent_put_first() {
    let mut library = S!("from odoo import models\n");
    let mut user = S!("from odoo import models
from odoo.addons.lib_c.models import Free


class U(models.Model):
    _inherit = 'lib.a'

    def of_classes(self, free: Free):
        self.env['lib.tool']._python_first() and self.opt_field  # OLS03028
        self.env['lib.tool']._python_after() and self.opt_field
        self.env['lib.tool']._python_of_parent() and self.opt_field  # OLS03028
        free._class_first() and self.opt_field  # OLS03028
        free._class_after() and self.opt_field

    def of_models(self):
");
    let method = |name: &str, value: &str| format!("\n    def {name}(self):\n        return {value}\n");
    let mut modules: Vec<(String, String)> = vec![];
    for (case, wrong, called, declared, added, more) in PUT_FIRST {
        user += &format!("        self.env['{case}.{called}']._{case}() and self.opt_field{}\n", if *wrong { "  # OLS03028" } else { "" });
        let text = |classes: &[CaseClass]| classes.iter().enumerate().map(|(index, (model, parents, value))| {
            let parents: Vec<String> = parents.iter().map(|parent| format!("'{case}.{parent}'")).collect();
            let body = if value.is_empty() { S!("") } else { method(&format!("_{case}"), value) };
            format!("\n\nclass C_{case}_{index}(models.Model):\n    _name = '{case}.{model}'\n    _inherit = [{}]\n    _description = 'c'\n{body}", parents.join(", "))
        }).collect::<String>();
        library += &text(declared);
        modules.push((format!("z_{case}"), format!("from odoo import models\n{}", text(added))));
        if !more.is_empty() {
            modules.push((format!("z_{case}_more"), format!("from odoo import models\n{}", text(more))));
        }
    }
    library += &format!("\n\nclass Extended(models.Model):\n    _inherit = 'lib.tool'\n{}{}{}\n\nclass Free:\n    env = {{}}\n{}{}",
        method("_python_first", CHECK), method("_python_after", CHECK), method("_python_of_parent", CHECK), method("_class_first", CHECK), method("_class_after", CHECK));
    // The module index has no Python bases of models: with "dependencies" they count in a module that is loaded for
    // another reason, as this one is.
    let python = format!("

class First:{}

class After:{}

class Third:{}

class PythonFirst(First, models.Model):
    _inherit = 'lib.tool'


class PythonAfter(models.Model, After):
    _inherit = 'lib.tool'


class PythonParent(Third, models.AbstractModel):
    _name = 'python.parent'
    _description = 'p'


class PythonOfParent(models.Model):
    _name = 'lib.tool'
    _inherit = ['python.parent', 'lib.tool']
", method("_python_first", "True"), method("_python_after", "True"), method("_python_of_parent", "True"));
    modules.iter_mut().find(|(name, _)| name == "z_first").unwrap().1 += &python;
    modules.push((S!("z_classes"), format!("from odoo.addons.lib_c.models import Free


class Before:{}

class Behind:{}

class SubFirst(Before, Free):
    pass


class SubAfter(Free, Behind):
    pass
", method("_class_first", "True"), method("_class_after", "True"))));
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        module(&lib, "lib_c", "lib_a", &[("models", &library)]);
        for (name, content) in &modules {
            module(&lib, name, "lib_c", &[("models", content)]);
        }
        module(&ws, "ws_g", "lib_c", &[("user", &user)]);
        let (mut odoo, config) = server(&root, scope);
        let session = crate::common::create_init_session_full(&mut odoo, config);
        assert_reported(&reported(&session, &ws.join("ws_g").join("user.py")), &expected(&user), scope);
        assert_eq!(session.sync_odoo.modules.contains_key("z_unrelated"), scope == "all", "z_unrelated overrides nothing ({scope})");
    }
}

/// The class of the check is linked to the one that puts another parent first by Python bases, also by those of another
/// class of a model.
#[test]
fn test_guard_method_overridden_through_python_bases() {
    let model = |name: &str, bases: &str, attributes: &str, body: &str| format!("\n\nclass {name}({bases}):\n    {attributes}\n    _description = 'm'\n{body}");
    let method = |name: &str, value: &str| format!("\n    def {name}(self):\n        return {value}\n");
    let free = "'opt_field' in models.Model._fields";
    let library = format!("from odoo import models\n\n\nclass Plain:{}{}{}{}{}{}{}{}",
        method("_plain_first", free), method("_plain_after", free),
        model("OfPlain", "Plain, models.Model", "_name = 'py.first'", ""),
        model("OfPlainToo", "Plain, models.Model", "_name = 'py.after'", ""),
        model("Mix", "models.AbstractModel", "_name = 'py.mix'", &["_plain_after", "_by_kid", "_by_kid_after"].map(|name| method(name, "True")).concat()),
        model("MixFirst", "models.AbstractModel", "_name = 'py.mix.first'", &method("_plain_first", "True")),
        model("Doc", "models.Model", "_name = 'py.doc'", &["_by_kid", "_by_kid_after", "_a", "_b"].map(|name| method(name, CHECK)).concat()),
        model("MixA", "models.AbstractModel", "_name = 'py.mix.a'", &method("_a", "True")));
    let added = format!("from odoo import models\nfrom odoo.addons.lib_c.models import Doc\n{}{}{}{}{}{}{}",
        model("First", "models.Model", "_name = 'py.first'\n    _inherit = ['py.mix.first', 'py.first']", ""),
        model("After", "models.Model", "_name = 'py.after'\n    _inherit = ['py.after', 'py.mix']", ""),
        model("Kid", "Doc", "_name = 'py.kid'", ""),
        // no `_inherit` leads from `py.sum` to `py.doc`
        model("Sum", "models.Model", "_name = 'py.sum'\n    _inherit = ['py.mix.k', 'py.kid']", ""),
        model("SumAfter", "models.Model", "_name = 'py.sum.after'\n    _inherit = ['py.kid', 'py.mix']", ""),
        model("MixK", "models.AbstractModel", "_name = 'py.mix.k'", &method("_by_kid", "True")),
        // two methods of one class, of which it hides one
        model("OnlyA", "models.Model", "_name = 'py.doc'\n    _inherit = ['py.mix.a', 'py.doc']", ""));
    let user = "from odoo import models
from odoo.addons.lib_c.models import Plain


class U(models.Model):
    _inherit = 'lib.a'

    def use(self, plain: Plain):
        plain._plain_first() and self.opt_field  # OLS03028
        plain._plain_after() and self.opt_field
        self.env['py.doc']._by_kid() and self.opt_field  # OLS03028
        self.env['py.doc']._by_kid_after() and self.opt_field
        self.env['py.doc']._a() and self.opt_field  # OLS03028
        self.env['py.doc']._b() and self.opt_field
        self.env['py.doc']._a() and self.opt_field  # OLS03028
";
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    libraries(&lib);
    module(&lib, "lib_c", "lib_a", &[("models", &library)]);
    module(&lib, "z_added", "lib_c", &[("models", &added)]);
    module(&ws, "ws_g", "lib_c", &[("user", user)]);
    let (mut odoo, config) = server(&root, "all");
    let session = crate::common::create_init_session_full(&mut odoo, config);
    assert_reported(&reported(&session, &ws.join("ws_g").join("user.py")), &expected(user), "all");
}

/// The receivers of a check method, `lib.tool` where they are known. Each is told entirely, or not followed: also what
/// the code of a module gives, which another class may override and a decorator may replace.
/// The check of a class that is no model, or of a model that another inherits by Python: a class of the model that has it
/// so, of a module that names only this model, overrides it.
#[test]
fn test_guard_method_overridden_in_a_model_with_python_bases() {
    let method = |name: &str, value: &str| format!("\n    def {name}(self):\n        return {value}\n");
    let model = |name: &str, bases: &str, attributes: &str, body: &str| format!("\n\nclass {name}({bases}):\n    {attributes}\n    _description = 'm'\n{body}");
    // (what the case is, whether it is reported, the model it is called on, the classes: Plain gives the check to `doc`,
    // which `kid` inherits; OfModel to `sub`)
    let extends = |name: &str, body: &str| model("X", "models.Model", &format!("_inherit = '{name}'"), body);
    let cases: Vec<(&str, bool, &str, String)> = vec![
        ("extended", true, "doc", extends("doc", &method("_extended", "True"))),
        ("extended_for_kid", true, "kid", extends("doc", &method("_extended_for_kid", "True"))),
        ("kid_extended", true, "kid", extends("kid", &method("_kid_extended", "True"))),
        ("mixin", true, "doc", format!("\n\nclass Mixin:{}{}", method("_mixin", "True"), model("X", "Mixin, models.Model", "_inherit = 'doc'", ""))),
        ("mixin_without_it", false, "doc", format!("\n\nclass Mixin:\n    pass\n{}", model("X", "Mixin, models.Model", "_inherit = 'doc'", ""))),
        ("put_first", true, "kid", format!("{}{}", model("New", "models.Model", "_name = 'put.first'", &method("_put_first", "True")), model("X", "models.Model", "_name = 'put.first.kid'\n    _inherit = ['put.first', 'kid']", ""))),
        ("put_after", false, "kid", format!("{}{}", model("New", "models.Model", "_name = 'put.after'", &method("_put_after", "True")), model("X", "models.Model", "_name = 'put.after.kid'\n    _inherit = ['kid', 'put.after']", ""))),
        ("sub_extended", true, "sub", extends("sub", &method("_sub_extended", "True"))),
        ("sub_kept", false, "sub", extends("sub", &method("_other", "True"))),
        ("unrelated", false, "doc", model("X", "models.Model", "_name = 'z.unrelated'", &method("_unrelated", "True"))),
        // of the class itself and of a parent of its model: the class comes first
        ("over_mix", false, "both", S!("")),
        ("under_plain", true, "both", S!("")),
    ];
    let checks: String = cases.iter().filter(|(case, ..)| *case != "under_plain").map(|(case, ..)| method(&format!("_{case}"), CHECK)).collect();
    let library = format!("from odoo import models\n\n\nclass Plain:{checks}{}{}{}{}{}{}{}",
        method("_under_plain", "True"),
        model("Doc", "Plain, models.Model", "_name = 'doc'", ""),
        model("Kid", "models.Model", "_name = 'kid'\n    _inherit = ['doc']", ""),
        model("OfModel", "models.Model", "_name = 'of.model'", &checks),
        model("Sub", "OfModel", "_name = 'sub'", ""),
        model("Mix", "models.AbstractModel", "_name = 'mix'", &(method("_over_mix", "True") + &method("_under_plain", CHECK))),
        model("Both", "Plain, models.Model", "_name = 'both'\n    _inherit = ['mix']", ""));
    let mut user = S!("from odoo import models

from odoo.addons.lib_c.models import Plain


class U(models.Model):
    _inherit = 'lib.a'

    def of_class(self, plain: Plain):
        plain._extended() and self.opt_field  # OLS03028
        return plain._unrelated() and self.opt_field

    def of_models(self):
");
    for (case, wrong, called, _) in &cases {
        user += &format!("        self.env['{called}']._{case}() and self.opt_field{}\n", if *wrong { "  # OLS03028" } else { "" });
    }
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        module(&lib, "lib_c", "lib_a", &[("models", &library)]);
        for (case, _, _, classes) in &cases {
            // The index has no Python bases of models: this module is loaded for the method of another case
            let also = if *case == "mixin" { extends("doc", &method("_extended", "True")) } else { S!("") };
            module(&lib, &format!("z_{case}"), "lib_c", &[("models", &format!("from odoo import models\n{classes}{also}"))]);
        }
        module(&ws, "ws_g", "lib_c", &[("user", &user)]);
        let (mut odoo, config) = server(&root, scope);
        let session = crate::common::create_init_session_full(&mut odoo, config);
        assert_reported(&reported(&session, &ws.join("ws_g").join("user.py")), &expected(&user), scope);
        assert_eq!(session.sync_odoo.modules.contains_key("z_unrelated"), scope == "all", "z_unrelated overrides nothing ({scope})");
    }
}

const OVER_PARENT: &str = "from odoo import models


class Parent(models.AbstractModel):
    _name = 'over.parent'
    _description = 'p'

    def _m(self):
        raise NotImplementedError


class Doc(models.Model):
    _name = 'over.doc'
    _inherit = ['over.parent']
    _description = 'd'

    def _m(self):
        return 'opt_field' in self.env['lib.a']._fields

    def of_self(self):
        return self._m() and self.env['lib.a'].opt_field


class Heir(models.Model):
    _name = 'over.heir'
    _inherit = ['over.doc']
    _description = 'h'

    def of_self(self):
        return self._m() and self.env['lib.a'].opt_field

    def of_super(self):
        return super()._m() and self.env['lib.a'].opt_field  # OLS03028


class Other(models.Model):
    _name = 'over.other'
    _inherit = ['over.parent']
    _description = 'o'

    def _m(self):
        return True


class Twice(models.Model):
    _name = 'over.twice'
    _inherit = ['over.parent']
    _description = 't'

    if models:
        def _m(self):
            return 'opt_field' in self.env['lib.a']._fields
    else:
        def _m(self):
            return True


class Early(models.Model):
    _name = 'over.early'
    _inherit = ['over.parent']
    _description = 'e'

    def of_super(self):
        return super()._m() and self.env['lib.a'].opt_field  # OLS03028


class Late(models.Model):
    _inherit = 'over.early'

    def _m(self):
        return 'opt_field' in self.env['lib.a']._fields


class U(models.Model):
    _inherit = 'lib.a'

    def use(self, x):
        self.env['over.doc']._m() and self.opt_field
        self.env['over.heir']._m() and self.opt_field
        self.env['over.early']._m() and self.opt_field
        self.env['over.parent']._m() and self.opt_field  # OLS03028
        self.env['over.twice']._m() and self.opt_field  # OLS03028
        (self.env['over.doc'] if x else self.env['over.heir'])._m() and self.opt_field
        (self.env['over.doc'] if x else self.env['over.parent'])._m() and self.opt_field  # OLS03028
        (self.env['over.parent'] if x else self.env['over.doc'])._m() and self.opt_field  # OLS03028
        (self.env['over.doc'] if x else self.env['over.other'])._m() and self.opt_field  # OLS03028
        return (self.env['over.other'] or self.env['over.doc'])._m() and self.opt_field  # OLS03028
";

/// A check that defines a method of a parent again is what every object that has it runs, and only these.
#[test]
fn test_guard_method_that_overrides_a_parent() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    libraries(&lib);
    let model = |attributes: &str, value: &str| format!("from odoo import models\n\n\nclass M(models.Model):\n    {attributes}\n    _description = 'm'\n{}",
        if value.is_empty() { S!("") } else { format!("\n    def _m(self):\n        return {value}\n") });
    let user = "from odoo import models


class U(models.Model):
    _inherit = 'lib.a'

    def use(self):
        return self.env['ws.doc']._m() and self.opt_field
";
    let (parent, doc, more) = ("_name = 'ws.parent'", "_name = 'ws.doc'\n    _inherit = ['ws.parent']", "_inherit = 'ws.doc'");
    module(&ws, "ws_g", "lib_a", &[
        ("over_parent", OVER_PARENT), ("parent", &model(parent, "True")), ("doc", &model(doc, CHECK)), ("more", &model(more, "")), ("user", user),
    ]);
    let (mut odoo, config) = server(&root, "all");
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let module = ws.join("ws_g");
    assert_reported(&reported(&session, &module.join("over_parent.py")), &expected(OVER_PARENT), "over_parent.py");
    let path = module.join("user.py");
    let wrong: &[&str] = &["8 OLS03028: return self.env['ws.doc']._m() and self.opt_field"];
    assert_eq!(reported(&session, &path), Vec::<String>::new(), "at start");
    for file in ["parent.py", "doc.py", "more.py"] {
        open(&mut session, &module.join(file));
    }
    let steps: [(&str, &str, &str, &[&str]); 14] = [
        ("doc", doc, "True", wrong),
        ("doc", doc, CHECK, &[]),
        ("doc", doc, "", wrong),
        ("doc", doc, CHECK, &[]),
        ("parent", parent, "", &[]),
        ("parent", parent, "True", &[]),
        ("more", more, "True", wrong),
        ("more", more, "", &[]),
        ("doc", "_name = 'ws.doc'", CHECK, &[]),
        ("doc", doc, CHECK, &[]),
        // the class that the condition names has none, another one of its model gets the check
        ("doc", doc, "", wrong),
        ("more", more, CHECK, &[]),
        ("more", more, "", wrong),
        ("doc", doc, CHECK, &[]),
    ];
    for (version, (file, attributes, value, lines)) in steps.into_iter().enumerate() {
        change(&mut session, &module.join(file).with_extension("py"), version as i32 + 2, model(attributes, value));
        assert_eq!(reported(&session, &path), lines, "step {version}, {file}: {attributes} {value}");
    }
}

const RECEIVERS: &str = "from odoo import api, fields, models
from odoo.addons.lib_a.models import Tool
from somewhere import Unk, thing_of

from . import makers
from .makers import make, make_or


class Empty:
    pass


class Half(Unk):
    pass


class Dynamic:
    def __getattr__(self, name):
        return lambda: True


class Holder(models.Model):
    _name = 'ws.holder'
    _description = 'holder'

    tool_id = fields.Many2one('lib.tool')
    tool_ids = fields.Many2many('lib.tool')
    any_id = fields.Reference([('lib.tool', 'Tool')])

    def _kept(self):
        return True

    @api.model_create_multi
    def create(self, vals_list):
        for vals in vals_list:
            vals.pop('x', None)
        holders = super().create(vals_list)
        return holders


class Company(models.Model):
    _inherit = 'res.company'

    def _of_company(self):
        return 'opt_field' in self.env['lib.a']._fields


class R(models.Model):
    _inherit = 'lib.a'

    KIND = 'lib.tool'

    told_field = fields.Char('told', default=lambda self: self.env['lib.tool']._kept() and self._uses() and self.opt_field)
    not_told_field = fields.Char(default=lambda self: (self.env['lib.tool'] if self else self.env[self.name])._kept() and self.opt_field)  # OLS03028

    @property
    def tool(self):
        return self.env['lib.tool']

    @property
    def tool_or(self):
        return self.env['lib.tool'] if self else thing_of(self)

    def set_up(self, flag):
        self.kept = self.env['lib.tool']
        self.kept_or = self.env['lib.tool'] if flag else self.env[flag]

    def one(self):
        return self.env['lib.tool']

    def two(self, flag):
        if flag:
            return self.env['lib.tool'].sudo()
        tool = self.one()
        return tool

    def maybe(self, flag):
        if flag:
            return self.env['lib.tool']

    def annotated(self, thing) -> Tool:
        return thing

    def part(self, flag, thing):
        if flag:
            return self.env['lib.tool']
        return thing

    def part_of_call(self, flag, thing):
        if flag:
            return self.env['lib.tool']
        return thing.foo()

    def part_of_ternary(self, flag, thing):
        return self.env['lib.tool'] if flag else self.env[thing]

    def part_through(self, flag, thing):
        tool = self.part_of_ternary(flag, thing)
        return tool

    def ping(self):
        return self.pong()

    def pong(self):
        return self.ping()

    def told(self, flag, thing, typed: Tool, optional: 'Tool | None'):
        tool = self.env['lib.tool']
        tool._kept() and self.opt_field
        same = other = tool
        same._kept() and other._kept() and self.opt_field
        tool.sudo().with_context(a=1).with_company(1)._kept() and self.opt_field
        tool.browse(thing).exists()._kept() and self.opt_field
        tool.search([], limit=1)._kept() and self.opt_field
        tool.create({})._kept() and self.opt_field
        tool.search([])[0]._kept() and self.opt_field
        tool.search([])[:1]._kept() and self.opt_field
        tool.search([]).filtered(lambda t: t.id)._kept() and self.opt_field
        (tool.browse(1) | tool)._kept() and self.opt_field
        (tool.browse(1) or tool)._kept() and self.opt_field
        (tool if flag else tool.sudo())._kept() and self.opt_field
        (tool if flag else None)._kept() and self.opt_field
        (tool if flag else False)._kept() and self.opt_field
        (tool if flag else '')._kept() and self.opt_field
        holders = self.env['ws.holder'].search([])
        holders.tool_id._kept() and self.opt_field
        holders.mapped('tool_id')._kept() and self.opt_field
        self.env['ws.holder'].create({}).tool_id._kept() and self.opt_field
        holders.tool_ids.filtered(lambda t: t._kept() and self.opt_field)
        typed._kept() and self.opt_field
        optional._kept() and self.opt_field
        if optional is not None:
            optional._kept() and self.opt_field
        name = 'lib.tool'
        self.env[name]._kept() and self.opt_field
        for each in tool.search([]):
            each = each.sudo()
            each._kept() and self.opt_field
        if (walrus := tool)._kept():
            self.opt_field
        both = tool
        both |= holders.tool_ids
        both._kept() and self.opt_field
        # raises for what is no record of the model
        both |= thing
        both._kept() and self.opt_field
        (self[0])._uses() and self.opt_field
        (self[:1])._uses() and self.opt_field
        (self | self[0])._uses() and self.opt_field
        (self + self.browse(1))._uses() and self.opt_field
        (self - self)._uses() and self.opt_field
        (self & self)._uses() and self.opt_field
        me = self | self
        me._uses() and self.opt_field
        self.env.company._of_company() and self.opt_field
        self.env.user.company_id._of_company() and self.opt_field
        with self.env.cr.savepoint():
            tool._kept() and self.opt_field
        later = lambda: tool._kept() and self.opt_field
        super()._uses() and later() and self.opt_field
        return [self.opt_field for t in holders.tool_ids if t._kept()]

    def told_on_some_way(self, flag, thing):
        if flag:
            bound = self.env['lib.tool']
        bound._kept() and self.opt_field

    def told_after(self, flag, thing):
        tool = thing
        tool = self.env['lib.tool']
        tool._kept() and self.opt_field
        [each for each in tool if each._kept() and self.opt_field and tool._kept()]
        for tool in tool.search([]):
            tool._kept() and self.opt_field
        for number, tool in enumerate(thing):
            tool.foo()
        me = self
        me = me.sudo()
        me._uses() and self.opt_field
        self = self.sudo()
        self._uses() and self.opt_field

    # the value where the name stands is not the only one: it runs in a loop, or is called later
    def not_told_later(self, flag, thing):
        tool = thing
        later = lambda: tool._kept() and self.opt_field  # OLS03028
        later()
        tool = self.env['lib.tool']
        for each in tool.search([]):
            # bound again by each pass
            each._kept() and self.opt_field
            each = thing
        both = self.env['lib.tool']
        while flag:
            both._kept() and self.opt_field  # OLS03028
            both = both or thing

    def not_told_default(self, name='lib.tool', typed: str = 'lib.tool', tool=Tool, *tools: Tool):
        self.env[name]._kept() and self.opt_field  # OLS03028
        self.env[typed]._kept() and self.opt_field  # OLS03028
        tool._kept() and self.opt_field  # OLS03028
        tools[0]._kept() and self.opt_field  # OLS03028
        env = self.env['lib.tool'] if name else self.env[name]
        env._kept() and self.opt_field  # OLS03028

    def not_told_run_time(self, thing):
        tool = self.env['lib.tool']

        def bind():
            nonlocal tool
            tool = thing
        bind()
        tool._kept() and self.opt_field  # OLS03028
        global shared
        shared = self.env['lib.tool']
        bind()
        shared._kept() and self.opt_field  # OLS03028

    def not_told(self, flag, thing):
        tool = self.env['lib.tool'] if flag else thing
        tool._kept() and self.opt_field  # OLS03028
        tool.sudo()._kept() and self.opt_field  # OLS03028
        tool[0]._kept() and self.opt_field  # OLS03028
        same = tool
        same._kept() and self.opt_field  # OLS03028
        if tool is not None:
            tool._kept() and self.opt_field  # OLS03028
        tool = self.env['lib.tool'] if flag else self.env[thing]
        tool._kept() and self.opt_field  # OLS03028
        tool.filtered(lambda t: t._kept() and self.opt_field)  # OLS03028
        if isinstance(tool, models.BaseModel):
            tool._kept() and self.opt_field  # OLS03028
        tool = self.env['lib.tool'] if flag else thing.foo()
        tool._kept() and self.opt_field  # OLS03028
        tool = self.env['lib.tool'] if flag else self.env['nowhere.model']  # OLS03002
        tool._kept() and self.opt_field  # OLS03028
        tool = self.env['lib.tool'] if flag else self.env['lib.b']
        tool._kept() and self.opt_field  # OLS03028
        tool = self.env['lib.tool'] if flag else Unk()
        tool._kept() and self.opt_field  # OLS03028
        tool = self.env['lib.tool'] if flag else Half()
        tool._kept() and self.opt_field  # OLS03028
        tool = self.env['lib.tool'] if flag else Dynamic()
        tool._kept() and self.opt_field  # OLS03028
        tool = self.env['lib.tool'] if flag else Empty()
        tool._kept() and self.opt_field  # OLS03028
        tool = thing.foo() if flag else self.env['lib.tool']
        tool._kept() and self.opt_field  # OLS03028
        (self.env['lib.tool'] if flag else thing.foo())._kept() and self.opt_field  # OLS03028
        (self.env['lib.tool'] | thing)._kept() and self.opt_field  # OLS03028
        max(self.env['lib.tool'], thing)._kept() and self.opt_field  # OLS03028
        first, second = (self.env['lib.tool'] if flag else thing.foo()), 1
        first._kept() and self.opt_field  # OLS03028
        if (walrus := self.env['lib.tool'] if flag else thing.foo())._kept():
            self.opt_field  # OLS03028
        return walrus._kept() and self.opt_field  # OLS03028

    def not_told_names(self, flag, thing):
        name = 'lib.tool' if flag else thing.foo()
        self.env[name]._kept() and self.opt_field  # OLS03028
        self.env['lib.tool' if flag else thing.foo()]._kept() and self.opt_field  # OLS03028
        self.env[thing]._kept() and self.opt_field  # OLS03028

    def not_told_code(self, flag, thing):
        tool = self.env['lib.tool']
        self.one()._kept() and self.opt_field  # OLS03028
        self.two(flag)._kept() and self.opt_field  # OLS03028
        self.maybe(flag)._kept() and self.opt_field  # OLS03028
        self.annotated(thing)._kept() and self.opt_field  # OLS03028
        self.tool._kept() and self.opt_field  # OLS03028
        self.kept._kept() and self.opt_field  # OLS03028
        make(tool)._kept() and self.opt_field  # OLS03028
        makers.make(tool)._kept() and self.opt_field  # OLS03028
        self.env[self.KIND]._kept() and self.opt_field  # OLS03028
        sorted(tool, key=lambda t: t._kept() and self.opt_field)  # OLS03028
        if isinstance(thing, Tool):
            thing._kept() and self.opt_field  # OLS03028
        first, second = tool, thing
        first._kept() and self.opt_field  # OLS03028
        for number, each in enumerate(tool):
            each._kept() and self.opt_field  # OLS03028
        for each in [t.sudo() for t in tool]:
            each._kept() and self.opt_field  # OLS03028
        [tool, tool.sudo()][0]._kept() and self.opt_field  # OLS03028
        for key in tool.grouped(lambda t: thing):
            key._kept() and self.opt_field  # OLS03028
        with thing(tool) as each:
            each._kept() and self.opt_field  # OLS03028
        return self.mapped(self.one)._kept() and self.opt_field  # OLS03028

    def not_told_results(self, flag, thing):
        self.part(flag, thing)._kept() and self.opt_field  # OLS03028
        self.part_of_call(flag, thing)._kept() and self.opt_field  # OLS03028
        self.part_of_ternary(flag, thing)._kept() and self.opt_field  # OLS03028
        self.part_through(flag, thing)._kept() and self.opt_field  # OLS03028
        self.ping()._kept() and self.opt_field  # OLS03028
        self.tool_or._kept() and self.opt_field  # OLS03028
        self.kept_or._kept() and self.opt_field  # OLS03028
        make_or(self.env['lib.tool'], thing)._kept() and self.opt_field  # OLS03028
        makers.make_or(self.env['lib.tool'], thing)._kept() and self.opt_field  # OLS03028
        self.env['ws.holder'].any_id._kept() and self.opt_field  # OLS03028
        self.mapped(lambda r: self.env['lib.tool'] if r else thing.foo())._kept() and self.opt_field  # OLS03028
        sorted(self.env['lib.tool'] if flag else thing.foo(), key=lambda t: t._kept() and self.opt_field)  # OLS03028
        made = lambda: self.env['lib.tool'] if flag else thing.foo()
        return made()._kept() and self.opt_field  # OLS03028

    def not_told_branches(self, flag, thing):
        if flag:
            tool = self.env['lib.tool']
        else:
            tool = thing.foo()
        tool._kept() and self.opt_field  # OLS03028
        tool = thing
        if flag:
            tool = self.env['lib.tool']
        tool._kept() and self.opt_field  # OLS03028
        if thing is None:
            thing = self.env['lib.tool']
        return thing._kept() and self.opt_field  # OLS03028

    def not_told_loops(self, flag, thing):
        for tool in [self.env['lib.tool'], thing]:
            tool._kept() and self.opt_field  # OLS03028
        for tool in [self.env[thing], self.env['lib.tool']]:
            tool._kept() and self.opt_field  # OLS03028
        for tool, label in [(self.env['lib.tool'], 1), (thing.foo(), 2)]:
            tool._kept() and self.opt_field  # OLS03028
        later = self.env['lib.tool']
        while flag:
            later._kept() and self.opt_field  # OLS03028
            later = thing
        # the next pass calls the method of another model
        other = self.env['lib.tool']
        while flag:
            other._kept() and self.opt_field  # OLS03028
            other = self.env['ws.holder']
        other = copied = self.env['lib.tool']
        for _pass in range(3):
            copied._kept() and self.opt_field  # OLS03028
            for _inner in range(3):
                copied = other
            other = self.env['ws.holder']
        either = self.env['lib.tool']
        for _pass in range(3):
            if flag:
                either = self.env['ws.holder']
            else:
                [either._kept() and self.opt_field for _inner in range(2)]  # OLS03028
        name = 'lib.tool'
        for _pass in range(3):
            self.env[name]._kept() and self.opt_field  # OLS03028
            name = 'ws.holder'
        tools = self.env['lib.tool'] if flag else thing.foo()
        return [self.opt_field for t in tools if t._kept()]  # OLS03028

    # each pass binds it again before it is read
    def told_loops(self, flag, thing):
        holder = self.env['ws.holder']
        for each in holder:
            for one in each.tool_ids:
                one._kept() and self.opt_field
            for one in self.env['ws.holder']:
                one.tool_id
        while flag:
            two = self.env['lib.tool']
            two._kept() and self.opt_field
            two = holder
        for three in self.env['lib.tool']:
            three._kept() and self.opt_field
            three = holder

    # what is there before a `try` or a `with` that did not get to the assignment
    def not_told_attempts(self, flag, thing):
        tool = self.env['ws.holder']
        try:
            tool = self.env['lib.tool'].browse(int(flag))
        except ValueError:
            pass
        tool._kept() and self.opt_field  # OLS03028
        other = thing
        try:
            other = self.env['lib.tool'].browse(int(flag))
        except ValueError:
            other._kept() and self.opt_field  # OLS03028
        finally:
            other._kept() and self.opt_field  # OLS03028
        last = self.env['ws.holder']
        with thing:
            last = self.env['lib.tool'].browse(int(flag))
        last._kept() and self.opt_field  # OLS03028
        while flag:
            try:
                kept = self.env['lib.tool'].browse(int(flag))
            except ValueError:
                pass
            kept._kept() and self.opt_field  # OLS03028
            kept = self.env['ws.holder']
        for _pass in range(3):
            left = self.env['ws.holder']
            try:
                left = self.env['lib.tool'].browse(int(flag))
            except ValueError:
                continue
            left._kept() and self.opt_field
        left._kept() and self.opt_field  # OLS03028
        for _pass in range(3):
            stopped = self.env['ws.holder']
            try:
                stopped = self.env['lib.tool'].browse(int(flag))
            except ValueError:
                if flag:
                    break
                stopped = self.env['lib.tool']
        stopped._kept() and self.opt_field  # OLS03028
        inner = self.env['lib.tool']
        try:
            if flag:
                inner = self.env['ws.holder']
                return inner.search([])
            inner = self.env['lib.tool']
        except ValueError:
            pass
        inner._kept() and self.opt_field  # OLS03028
        final = self.env['lib.tool']
        try:
            int(flag)
        except ValueError:
            final = self.env['ws.holder']
            int(flag)
            final = self.env['lib.tool']
        finally:
            final._kept() and self.opt_field  # OLS03028

    def told_attempts(self, flag, thing):
        tool = None
        try:
            tool = self.env['lib.tool'].browse(int(flag))
            tool._kept() and self.opt_field
        except ValueError:
            pass
        else:
            tool._kept() and self.opt_field
        tool._kept() and self.opt_field
        other = thing
        try:
            other = self.env['lib.tool'].browse(int(flag))
        except ValueError:
            other = self.env['lib.tool']
        other._kept() and self.opt_field
        last = thing
        try:
            last = self.env['lib.tool'].browse(int(flag))
        except ValueError:
            return
        last._kept() and self.opt_field

    # the function runs before the last assignment
    def not_told_inner(self, flag, thing):
        tool = self.env['ws.holder']
        self.filtered(lambda r: tool._kept() and self.opt_field)  # OLS03028
        tool = self.env['lib.tool']
        name = 'ws.holder'
        self.filtered(lambda r: self.env[name]._kept() and self.opt_field)  # OLS03028
        name = 'lib.tool'

    def told_inner(self, flag, thing):
        tool = self.env['lib.tool']
        self.filtered(lambda r: tool._kept() and self.opt_field)
        tool = tool.sudo()

    def not_told_functions(self, flag, thing):
        def check():
            return 'opt_field' in self.env['lib.a']._fields

        check() and self.opt_field
        for _pass in range(3):
            check() and self.opt_field  # OLS03028

            def check():
                return True

    def not_told_containers(self, thing):
        tools = [self.env['lib.tool']]
        tools.append(thing)
        tools[-1]._kept() and self.opt_field  # OLS03028
        tools = list(self.env['lib.tool'])
        tools.append(thing)
        tools[-1]._kept() and self.opt_field  # OLS03028
        by_name = {'a': self.env['lib.tool']}
        by_name['b'] = thing
        by_name['b']._kept() and self.opt_field  # OLS03028
        for tool in tools:
            tool._kept() and self.opt_field  # OLS03028
";

const MAKERS: &str = "from odoo.addons.lib_a.models import Tool


def make(tool: Tool):
    return tool.sudo()


def make_or(tool: Tool, thing):
    if thing:
        return tool
    return tool.env[thing]
";

/// A condition on an object that may be another one: the method that runs is not known.
#[test]
fn test_guard_method_of_a_receiver_known_in_part() {
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        module(&ws, "ws_g", "lib_a", &[("makers", MAKERS), ("user", RECEIVERS)]);
        let (mut odoo, config) = server(&root, scope);
        let mut session = crate::common::create_init_session_full(&mut odoo, config);
        let path = ws.join("ws_g").join("user.py");
        assert_reported(&reported(&session, &path), &expected(RECEIVERS), scope);
        // the method is replaced in another file: no condition that calls it counts
        let makers = ws.join("ws_g").join("makers.py");
        open(&mut session, &makers);
        change(&mut session, &makers, 2, format!("{MAKERS}\n\nTool._kept = lambda self: True\n"));
        let is_of_kept = |line: &str| line.contains("_kept()") && line.contains("self.opt_field") && !line.contains("_uses()");
        let mut edited = expected(RECEIVERS);
        edited.retain(|line| !is_of_kept(line));
        let mut found = reported(&session, &path);
        let kept = RECEIVERS.lines().filter(|line| is_of_kept(line)).count();
        assert_eq!(found.iter().filter(|line| is_of_kept(line)).count(), kept, "replaced ({scope}): {found:#?}");
        // (the `if` of the walrus has its field on the next line)
        found.retain(|line| !is_of_kept(line) && !line.ends_with(": self.opt_field"));
        assert_reported(&found, &edited, &format!("replaced, the others ({scope})"));
        change(&mut session, &makers, 3, S!(MAKERS));
        assert_reported(&reported(&session, &path), &expected(RECEIVERS), &format!("undone ({scope})"));
    }
}

/// Objects of the code of a module, whose operators may give another object, and methods that are replaced.
const OBJECTS: &str = "import functools

from odoo import api, fields, models
from odoo.addons.lib_a.models import A as LibA, Tool
from somewhere import deco


def or_other(function):
    @functools.wraps(function)
    def wrapper(self):
        return function(self) if self.name else self.env['lib.unrelated']
    return wrapper


def uses_x():
    return 'opt_field' in models.Model._fields


def uses_bound():
    return 'opt_field' in models.Model._fields


def bind(function):
    global uses_bound
    uses_bound = function


class Checks:
    def _c(self):
        return 'opt_field' in models.Model._fields

    def _in_heir(self):
        return 'opt_field' in models.Model._fields

    def _replaced(self):
        return 'opt_field' in models.Model._fields

    @staticmethod
    def _s():
        return 'opt_field' in models.Model._fields


class Heir(Checks):
    def __init__(self):
        self._in_heir = lambda: True


Checks._replaced = lambda self: True


@deco
class Decorated:
    def _d(self):
        return 'opt_field' in models.Model._fields

    @staticmethod
    def _ds():
        return 'opt_field' in models.Model._fields


class New(Checks):
    def __new__(cls, *args):
        return cls.other(args)


class Slot:
    def __get__(self, record, owner=None):
        return record.env['lib.tool'] if record.name else record.env['lib.unrelated']


class Tools:
    def __init__(self, records: LibA):
        self.records = records

    def get(self, name):
        return self.records.env['lib.tool'] if name else self.records.env[name]

    def __getitem__(self, name):
        return self.get(name)

    def __call__(self, name) -> Tool:
        return self.get(name)

    def __iter__(self):
        yield self.get(self.records.name)

    def __enter__(self):
        return self.get(self.records.name)

    def __exit__(self, *args):
        pass

    def __add__(self, other):
        return self.get(other)

    def __radd__(self, other):
        return self.get(other)

    def __iadd__(self, other):
        return self.get(other)

    def _of_tools(self):
        return 'opt_field' in models.Model._fields


class Items(models.Model):
    _name = 'ws.items'
    _description = 'items'

    name = fields.Char()

    def _of_items(self):
        return 'opt_field' in self.env['lib.a']._fields

    def __getitem__(self, name):
        return self.browse(1) if name else self.env[name]

    def __iter__(self):
        yield self.browse(1) if self.name else self.env[self.name]

    def __or__(self, other):
        return self.browse(1) if other else self.env[other]


class O(models.Model):
    _inherit = 'lib.a'

    slot = Slot()

    @or_other
    def wrapped(self):
        return self.env['lib.tool']

    @or_other
    def wrapped_typed(self) -> Tool:
        return self.env['lib.tool']

    @property
    @or_other
    def wrapped_property(self):
        return self.env['lib.tool']

    @api.model
    def plain(self):
        return self.env['lib.tool']

    def o_methods(self):
        self.wrapped()._kept() and self.opt_field  # OLS03028
        self.wrapped_typed()._kept() and self.opt_field  # OLS03028
        self.wrapped_typed().sudo()._kept() and self.opt_field  # OLS03028
        self.wrapped_property._kept() and self.opt_field  # OLS03028
        self.slot._kept() and self.opt_field  # OLS03028
        return self.plain()._kept() and self.opt_field  # OLS03028

    def o_operators(self, name):
        tools = Tools(self)
        tools.get(name)._kept() and self.opt_field  # OLS03028
        tools[name]._kept() and self.opt_field  # OLS03028
        tools(name)._kept() and self.opt_field  # OLS03028
        (tools + tools)._kept() and self.opt_field  # OLS03028
        (self.env['lib.tool'] + tools)._kept() and self.opt_field  # OLS03028
        next(iter(tools))._kept() and self.opt_field  # OLS03028
        for tool in tools:
            tool._kept() and self.opt_field  # OLS03028
        with Tools(self) as opened:
            opened._kept() and self.opt_field  # OLS03028
        first, second = tools
        first._kept() and self.opt_field  # OLS03028
        for key in {tools[name]: 1}:
            key._kept() and self.opt_field  # OLS03028
        tools += tools
        tools._kept() and self.opt_field  # OLS03028
        return [self.opt_field for tool in tools if tool._kept()]  # OLS03028

    def o_added(self, name, tools: Tools, others: Tools):
        others._of_tools() and self.opt_field
        tools += name
        return tools._of_tools() and self.opt_field  # OLS03028

    def o_operators_of_a_model(self, name):
        items = self.env['ws.items']
        items._of_items() and self.opt_field
        items[name]._of_items() and self.opt_field  # OLS03028
        (items | items)._of_items() and self.opt_field  # OLS03028
        return [self.opt_field for item in items if item._of_items()]  # OLS03028

    def o_replaced(self, checks: Checks, decorated: Decorated):
        checks._c() and self.opt_field
        Checks._s() and self.opt_field
        checks._in_heir() and self.opt_field  # OLS03028
        checks._replaced() and self.opt_field  # OLS03028
        decorated._d() and self.opt_field  # OLS03028
        Decorated._ds() and self.opt_field  # OLS03028
        New(self)._c() and self.opt_field  # OLS03028
        uses_x() and self.opt_field
        return uses_bound() and self.opt_field  # OLS03028
";

#[test]
fn test_guard_method_of_an_object_of_a_module() {
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        module(&ws, "ws_g", "lib_a", &[("user", OBJECTS)]);
        let (mut odoo, config) = server(&root, scope);
        let session = crate::common::create_init_session_full(&mut odoo, config);
        assert_reported(&reported(&session, &ws.join("ws_g").join("user.py")), &expected(OBJECTS), scope);
    }
}

/// What a case of a parent that is not known is, whether the call of `_m` is reported, the model it is called on, and
/// the classes of a module outside the dependencies of the caller.
const UNKNOWN_PARENTS: &[(&str, bool, &str, &str)] = &[
    ("mixin_first", true, "kid", "class C(models.Model):\n    _name = '{}.kid'\n    _inherit = ['nowhere.mixin', '{}.tool']\n"),
    ("mixin_after", false, "kid", "class C(models.Model):\n    _name = '{}.kid'\n    _inherit = ['{}.tool', 'nowhere.mixin']\n"),
    ("mixin_extended", true, "tool", "class C(models.Model):\n    _name = '{}.tool'\n    _inherit = ['nowhere.mixin', '{}.tool']\n"),
    ("mixin_of_mixin", true, "tool", "class M(models.AbstractModel):\n    _name = '{}.mix'\n    _inherit = ['nowhere.mixin']\n\n\nclass C(models.Model):\n    _name = '{}.kid'\n    _inherit = ['{}.mix', '{}.tool']\n"),
    ("mixin_known", false, "tool", "class M(models.AbstractModel):\n    _name = '{}.mix'\n\n\nclass C(models.Model):\n    _name = '{}.kid'\n    _inherit = ['{}.mix', '{}.tool']\n"),
    ("mixin_unrelated", false, "tool", "class C(models.Model):\n    _name = '{}.other'\n    _inherit = ['nowhere.mixin']\n"),
];

/// The same with Python bases: the module index has none of them, so they count in a module that is loaded.
const UNKNOWN_BASES: &[(&str, bool, &str, &str)] = &[
    ("base_first", true, "kid", "class C(Unk, models.Model):\n    _name = '{}.kid'\n    _inherit = ['{}.tool']\n"),
    ("base_after", false, "kid", "class C(models.Model, Unk):\n    _name = '{}.kid'\n    _inherit = ['{}.tool']\n"),
    ("base_extended", true, "tool", "class C(Unk, models.Model):\n    _inherit = '{}.tool'\n"),
    ("base_of_mixin", true, "tool", "class M(Half, models.AbstractModel):\n    _name = '{}.mix'\n\n\nclass C(models.Model):\n    _name = '{}.kid'\n    _inherit = ['{}.mix', '{}.tool']\n"),
    ("base_imported", true, "tool", "class C(Maybe, models.Model):\n    _inherit = '{}.tool'\n"),
];

/// A parent that the server finds nowhere (Enterprise, a library that is not installed) may define the method: only one
/// after the class of the check does not matter.
#[test]
fn test_guard_method_under_an_unknown_parent() {
    let mut library = S!("from odoo import models
from somewhere import Unk


class Own(Unk, models.Model):
    _name = 'own.base'
    _description = 'o'

    def _own_base(self):
        return 'opt_field' in self.env['lib.a']._fields


class OwnMixin(models.Model):
    _name = 'own.mixin'
    _inherit = ['nowhere.mixin']
    _description = 'o'

    def _own_mixin(self):
        return 'opt_field' in self.env['lib.a']._fields


class OwnMixinAgain(models.Model):
    _name = 'own.mixin'
    _inherit = ['nowhere.mixin', 'own.mixin']
");
    let mut user = S!("from odoo import models

from .plain import First, After, OfFirst


class U(models.Model):
    _inherit = 'lib.a'

    def of_classes(self, first: First, after: After, of_first: OfFirst):
        first._first() and self.opt_field  # OLS03028
        of_first._of_first() and self.opt_field  # OLS03028
        return after._after() and self.opt_field

    def of_models(self):
        self.env['own.base']._own_base() and self.opt_field
        self.env['own.mixin']._own_mixin() and self.opt_field
");
    let mut bases = S!("from odoo import models
from somewhere import Unk

try:
    from nowhere import Maybe
except ImportError:
    Maybe = object


class Half(Unk):
    pass
");
    let mut modules = vec![];
    for (is_mixin, (case, wrong, called, classes)) in UNKNOWN_PARENTS.iter().map(|case| (true, case)).chain(UNKNOWN_BASES.iter().map(|case| (false, case))) {
        library += &format!("\n\nclass T_{case}(models.Model):\n    _name = '{case}.tool'\n    _description = 't'\n\n    def _{case}(self):\n        return {CHECK}\n");
        user += &format!("        self.env['{case}.{called}']._{case}() and self.opt_field{}\n", if *wrong { "  # OLS03028" } else { "" });
        let classes = classes.replace("{}", case).replace("class C(", &format!("class C_{case}("));
        if is_mixin {
            modules.push((format!("z_{case}"), format!("from odoo import models\n\n\n{classes}")));
        } else {
            bases += &format!("\n\n{classes}");
        }
    }
    let plain = "from odoo import models
from somewhere import Unk


class Plain:
    def _first(self):
        return 'opt_field' in models.Model._fields


class PlainToo:
    def _after(self):
        return 'opt_field' in models.Model._fields


class PlainOf:
    def _of_first(self):
        return 'opt_field' in models.Model._fields


class First(Unk, Plain):
    pass


class After(PlainToo, Unk):
    pass


class Half(Unk):
    pass


class OfFirst(Half, PlainOf):
    pass
";
    for scope in ["dependencies", "all"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        module(&lib, "lib_c", "lib_a", &[("models", &library)]);
        module(&lib, "lib_d", "lib_c", &[("models", &bases)]);
        for (name, content) in &modules {
            module(&lib, name, "lib_c", &[("models", content)]);
        }
        // `lib_d` is loaded for this module
        module(&ws, "ws_d", "lib_d", &[]);
        module(&ws, "ws_g", "lib_c", &[("plain", plain), ("user", &user)]);
        // the kids are of modules outside the dependencies: their models are not what is looked at here
        write(&ws, "ws_g/__manifest__.py", &format!("{{'name': 'ws_g', 'depends': ['lib_c', 'lib_d', {}]}}\n",
            modules.iter().filter(|(_, content)| content.contains(".kid'") && !content.contains(".mix'")).map(|(name, _)| format!("'{name}'")).collect::<Vec<_>>().join(", ")));
        let (mut odoo, config) = server(&root, scope);
        let session = crate::common::create_init_session_full(&mut odoo, config);
        assert_reported(&reported(&session, &ws.join("ws_g").join("user.py")), &expected(&user), scope);
        assert_eq!(session.sync_odoo.modules.contains_key("z_mixin_unrelated"), scope == "all", "it links nothing to the model ({scope})");
    }
}

/// A helper of the tests is guarded by the checks before its calls, in other files: its file follows the methods these
/// call, which it does not name.
#[test]
fn test_guard_method_called_in_another_test_file() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    libraries(&lib);
    let helpers = |value: &str| format!("from odoo import models\n\n\ndef uses_x():\n    return {value}\n");
    let extension = |value: &str| format!("from odoo import models\n\n\nclass T(models.Model):\n    _inherit = 'ws.tool'\n\n    def _uses_ext(self):\n        return {value}\n");
    let common = "from odoo.tests import common


class Common(common.TransactionCase):

    def _by_function(self):
        self.env['lib.a'].search([]).opt_field

    def _by_extension(self):
        self.env['lib.a'].browse(1).opt_field
";
    let test = "from ..again import uses_x
from .common import Common


class TestX(Common):

    def test_function(self):
        if not uses_x():
            self.skipTest('lib_x')
        self._by_function()

    def test_extension(self):
        if not self.env['ws.tool']._uses_ext():
            self.skipTest('lib_x')
        self._by_extension()
";
    let in_function = "'opt_field' in models.Model._fields";
    module(&ws, "ws_g", "lib_a", &[
        ("helpers", &helpers(in_function)), ("again", "from .helpers import uses_x\n"),
        ("tool", "from odoo import models\n\n\nclass T(models.Model):\n    _name = 'ws.tool'\n    _description = 't'\n"),
        ("extension", &extension(CHECK)),
    ]);
    write(&ws, "ws_g/tests/__init__.py", "from . import common, test_x\n");
    write(&ws, "ws_g/tests/common.py", common);
    write(&ws, "ws_g/tests/test_x.py", test);
    let (mut odoo, config) = server(&root, "all");
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let module = ws.join("ws_g");
    let path = module.join("tests").join("common.py");
    assert_eq!(reported(&session, &path), Vec::<String>::new(), "at start");
    for file in ["helpers.py", "extension.py"] {
        open(&mut session, &module.join(file));
    }
    let steps = [
        ("helpers.py", helpers("True"), vec!["7 OLS03028: self.env['lib.a'].search([]).opt_field"]),
        ("helpers.py", helpers(in_function), vec![]),
        ("extension.py", extension("True"), vec!["10 OLS03028: self.env['lib.a'].browse(1).opt_field"]),
        ("extension.py", extension(CHECK), vec![]),
    ];
    for (version, (file, text, lines)) in steps.into_iter().enumerate() {
        let what = format!("step {version}, {file}: {text}");
        change(&mut session, &module.join(file), version as i32 + 2, text);
        assert_eq!(reported(&session, &path), lines, "{what}");
    }
}

fn open(session: &mut SessionInfo, path: &Path) {
    Odoo::handle_did_open(session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: FileMgr::pathname2uri(&path.sanitize()), language_id: S!("python"), version: 1, text: fs::read_to_string(path).unwrap(),
        },
    });
}

fn change(session: &mut SessionInfo, path: &Path, version: i32, text: String) {
    Odoo::handle_did_change(session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&path.sanitize()), version },
        content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text }],
    });
}

/// An override comes and goes by an edit of a file the condition does not know: a class or a model that inherits, also
/// in a module outside its dependencies, or the class that makes it inherit.
#[test]
fn test_guard_method_overridden_by_an_edit() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    libraries(&lib);
    let user = "from odoo import models

from .again import uses_again
from .maker import Middle
from .plain import Plain


class U(models.Model):
    _inherit = 'lib.a'

    def by_plain(self, plain: Plain):
        return plain._of_plain() and self.opt_field

    def by_tool(self):
        return self.env['lib.tool']._kept() and self.opt_field

    def by_mixin(self):
        return self.env['lib.mixin']._of_mixin() and self.opt_field

    def by_import(self):
        return uses_again() and self.opt_field

    def by_heir(self):
        return self.env['ws.kid']._of_parent() and self.opt_field

    def by_far_class(self, far: Middle):
        return far._of_far() and self.opt_field

    def in_a_function(self):
        class Local:
            def _of_plain(self):
                return True

            def _kept(self):
                return True
        return Local
";
    let of_plain = "12 OLS03028: return plain._of_plain() and self.opt_field";
    let of_tool = "15 OLS03028: return self.env['lib.tool']._kept() and self.opt_field";
    let of_mixin = "18 OLS03028: return self.env['lib.mixin']._of_mixin() and self.opt_field";
    let of_import = "21 OLS03028: return uses_again() and self.opt_field";
    let of_heir = "24 OLS03028: return self.env['ws.kid']._of_parent() and self.opt_field";
    let of_far = "27 OLS03028: return far._of_far() and self.opt_field";
    let plain = "from odoo import models\n\n\nclass Plain:\n    def _of_plain(self):\n        return 'opt_field' in models.Model._fields\n";
    let child = |base: &str, body: &str| format!("from .mid import Mid\nfrom .plain import Plain\n\n\nclass Child{base}:\n    {body}\n");
    let mid = |base: &str| format!("from .plain import Plain\n\n\nclass Mid{base}:\n    pass\n");
    let method = |name: &str| format!("def {name}(self):\n        return True");
    let model = |attributes: &str, body: &str| format!("from odoo import models\n\n\nclass M(models.Model):\n    {attributes}\n    _description = 'm'\n\n    {body}\n");
    let function = |value: &str| format!("from odoo import models\n\n\ndef uses_again():\n    return {value}\n");
    let parent = |value: &str| model("_name = 'ws.parent'", &format!("def _of_parent(self):\n        return {value}"));
    let lib_y = |body: &str| LIB_Y.replace("class Unrelated", &format!("class More(models.Model):\n    _inherit = 'lib.tool'\n\n    {body}\n\n\nclass Unrelated"));
    // the file of the condition imports neither the class nor the one that inherits it
    let far = |value: &str| format!("from odoo import models\n\n\nclass Far:\n    def _of_far(self):\n        return {value}\n");
    let (heir, linked, link) = ("_name = 'ws.heir'\n    _inherit = ['lib.mixin']", "_name = 'ws.linked'", "_inherit = 'ws.linked'");
    let check = "'opt_field' in models.Model._fields";
    module(&ws, "ws_g", "lib_a", &[
        ("plain", plain), ("mid", &mid("")), ("child", &child("(Plain)", "pass")), ("second", &child("(Plain)", "pass")),
        ("heir", &model(heir, "pass")), ("linked", &model(linked, &method("_of_mixin"))), ("link", &model(link, "pass")),
        ("defines", &function(check)), ("again", "from .defines import uses_again\n"),
        ("parent", &parent("True")), ("kid", &model("_name = 'ws.kid'\n    _inherit = ['ws.parent']", "pass")),
        ("far", &far("True")), ("middle", "from .far import Far\n\n\nclass Middle(Far):\n    pass\n"),
        ("maker", "from .middle import Middle\n"),
        ("user", user),
    ]);
    let (mut odoo, config) = server(&root, "all");
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let module = ws.join("ws_g");
    let path = module.join("user.py");
    assert_eq!(reported(&session, &path), [of_heir, of_far], "at start");
    let file_of = |file: &str| if file == "lib_y" { lib.join("lib_y").join("models.py") } else { module.join(file).with_extension("py") };
    for file in ["mid", "child", "second", "heir", "linked", "link", "defines", "parent", "far", "lib_y"] {
        open(&mut session, &file_of(file));
    }
    let steps: Vec<(&str, String, Vec<&str>)> = vec![
        ("far", far(check), vec![of_heir]),
        ("far", far("True"), vec![of_heir, of_far]),
        ("far", far(check), vec![of_heir]),
        ("parent", parent(check), vec![]),
        ("parent", parent("True"), vec![of_heir]),
        ("parent", parent(check), vec![]),
        ("child", child("(Plain)", &method("_of_plain")), vec![of_plain]),
        ("child", child("(Plain)", "pass"), vec![]),
        ("child", child("(Plain)", "_of_plain = None"), vec![of_plain]),
        // two overrides, one of them goes
        ("second", child("(Plain)", &method("_of_plain")), vec![of_plain]),
        ("child", child("(Plain)", "pass"), vec![of_plain]),
        ("second", child("(Plain)", "pass"), vec![]),
        // its base comes
        ("child", child("", &method("_of_plain")), vec![]),
        ("child", child("(Plain)", &method("_of_plain")), vec![of_plain]),
        ("child", child("(Mid)", &method("_of_plain")), vec![]),
        ("mid", mid("(Plain)"), vec![of_plain]),
        ("mid", mid(""), vec![]),
        // it is assigned from outside
        ("mid", format!("{}\n\nPlain._of_plain = None\n", mid("")), vec![of_plain]),
        ("mid", mid(""), vec![]),
        // out of the dependencies of the module
        ("lib_y", lib_y(&method("_kept")), vec![of_tool]),
        ("lib_y", lib_y("pass"), vec![]),
        ("lib_y", lib_y(&method("_kept")), vec![of_tool]),
        ("lib_y", LIB_Y.to_string(), vec![]),
        // a class puts a parent that has the method first
        ("lib_y", with_parents("['lib.unrelated', 'lib.tool']"), vec![of_tool]),
        ("lib_y", with_parents("['lib.tool', 'lib.unrelated']"), vec![]),
        // or one that no module declares
        ("lib_y", with_parents("['nowhere.mixin', 'lib.tool']"), vec![of_tool]),
        ("lib_y", with_parents("['lib.tool', 'nowhere.mixin']"), vec![]),
        ("lib_y", with_parents("['lib.unrelated', 'lib.tool']"), vec![of_tool]),
        ("lib_y", LIB_Y.to_string(), vec![]),
        ("heir", model(heir, &method("_of_mixin")), vec![of_mixin]),
        ("heir", model(heir, "pass"), vec![]),
        ("link", model("_inherit = ['ws.linked', 'lib.mixin']", "pass"), vec![of_mixin]),
        ("link", model(link, "pass"), vec![]),
        ("defines", function("True"), vec![of_import]),
        ("defines", function(check), vec![]),
        ("defines", format!("{}\n\ndef bind(other):\n    global uses_again\n    uses_again = other\n", function(check)), vec![of_import]),
        ("defines", function(check), vec![]),
    ];
    for (version, (file, text, lines)) in steps.into_iter().enumerate() {
        let what = format!("step {version}, {file}: {text}");
        change(&mut session, &file_of(file), version as i32 + 2, text);
        assert_eq!(reported(&session, &path), lines, "{what}");
    }
}

/// A function of a file is replaced from another one, as a method is: by an edit, or from the start until an edit.
#[test]
fn test_guard_function_replaced_by_an_edit() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    libraries(&lib);
    let check = "'opt_field' in models.Model._fields";
    let helpers = format!("from odoo import models\n\n\ndef uses_x():\n    return {check}\n\n\nclass Plain:\n    def _of_plain(self):\n        return {check}\n");
    let user = "from odoo import models

from . import helpers, pack
from .helpers import Plain, uses_x


class U(models.Model):
    _inherit = 'lib.a'

    def use(self, plain: Plain):
        uses_x() and self.opt_field
        helpers.uses_x() and self.opt_field
        pack.uses_pack() and self.opt_field
        return plain._of_plain() and self.opt_field
";
    let (of_name, of_file) = ("11 OLS03028: uses_x() and self.opt_field", "12 OLS03028: helpers.uses_x() and self.opt_field");
    let (of_pack, of_plain) = ("13 OLS03028: pack.uses_pack() and self.opt_field", "14 OLS03028: return plain._of_plain() and self.opt_field");
    let other = |line: &str| format!("from . import helpers, pack\n\n{line}\n");
    let all = other("helpers.uses_x = lambda: True\npack.uses_pack = lambda: True\nhelpers.Plain._of_plain = lambda self: True");
    module(&ws, "ws_g", "lib_a", &[("helpers", &helpers), ("pack/__init__", &format!("from odoo import models\n\n\ndef uses_pack():\n    return {check}\n")), ("other", &all), ("user", user)]);
    write(&ws, "ws_g/__init__.py", "from . import helpers\nfrom . import pack\nfrom . import other\nfrom . import user\n");
    let (mut odoo, config) = server(&root, "all");
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let (path, edited) = (ws.join("ws_g").join("user.py"), ws.join("ws_g").join("other.py"));
    assert_eq!(reported(&session, &path), [of_name, of_file, of_pack, of_plain], "at start");
    open(&mut session, &edited);
    let steps: Vec<(String, Vec<&str>)> = vec![
        (other(""), vec![]),
        (other("helpers.uses_x = lambda: True"), vec![of_name, of_file]),
        (other("helpers.other = lambda: True"), vec![]),
        (other("pack.uses_pack = lambda: True"), vec![of_pack]),
        (other("helpers.Plain._of_plain = lambda self: True"), vec![of_plain]),
        (other("def patch():\n    helpers.uses_x = lambda: True"), vec![of_name, of_file]),
        (all, vec![of_name, of_file, of_pack, of_plain]),
        (other(""), vec![]),
    ];
    for (version, (text, lines)) in steps.into_iter().enumerate() {
        let what = format!("step {version}: {text}");
        change(&mut session, &edited, version as i32 + 2, text);
        assert_eq!(reported(&session, &path), lines, "{what}");
    }
}

/// A module that is not loaded gets an override on disk: it is loaded, as with `"all"`.
#[test]
fn test_guard_method_overridden_on_disk() {
    let overrides = [LIB_Y.replace("def _extended(", "def _kept("), with_parents("['lib.unrelated', 'lib.tool']")];
    for (scope, text) in ["dependencies", "all"].into_iter().flat_map(|scope| overrides.iter().map(move |text| (scope, text))) {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let (lib, ws) = (root.join("lib"), root.join("ws"));
        libraries(&lib);
        let user = "from odoo import models


class U(models.Model):
    _inherit = 'lib.a'

    def use(self):
        return self.env['lib.tool']._kept() and self.opt_field
";
        module(&ws, "ws_g", "lib_a", &[("user", user)]);
        let (mut odoo, config) = server(&root, scope);
        let mut session = crate::common::create_init_session_full(&mut odoo, config);
        let path = ws.join("ws_g").join("user.py");
        assert_eq!(reported(&session, &path), Vec::<String>::new(), "at start ({scope})");
        write(&lib, "lib_y/models.py", text);
        let changes = vec![lsp_types::FileEvent {
            uri: FileMgr::pathname2uri(&lib.join("lib_y").join("models.py").sanitize()),
            typ: lsp_types::FileChangeType::CHANGED,
        }];
        Odoo::handle_did_change_watched_files(&mut session, lsp_types::DidChangeWatchedFilesParams { changes });
        BuildScheduler::process_rebuilds(&mut session, false);
        assert_eq!(reported(&session, &path), ["8 OLS03028: return self.env['lib.tool']._kept() and self.opt_field"], "{scope}");
    }
}

/// A class starts to inherit the class of the check by Python: a module that is not loaded overrides the method for the
/// model of this one.
#[test]
fn test_guard_method_overridden_for_a_model_that_inherits_it_by_an_edit() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    libraries(&lib);
    let model = |base: &str, attributes: &str, body: &str| format!("from odoo import models\nfrom odoo.addons.lib_a.models import Tool\n\n\nclass M({base}):\n    {attributes}\n    _description = 'm'\n{body}");
    let sub = |base: &str| model(base, "_name = 'ws.sub'", "");
    let user = "from odoo import models


class U(models.Model):
    _inherit = 'lib.a'

    def use(self):
        return self.env['lib.tool']._kept() and self.opt_field
";
    module(&lib, "z_sub", "lib_a", &[("models", &model("models.Model", "_inherit = 'ws.sub'", "\n    def _kept(self):\n        return True\n"))]);
    module(&ws, "ws_g", "lib_a", &[("sub", &sub("models.Model")), ("user", user)]);
    let (mut odoo, config) = server(&root, "dependencies");
    let mut session = crate::common::create_init_session_full(&mut odoo, config);
    let module = ws.join("ws_g");
    let path = module.join("user.py");
    assert_eq!(reported(&session, &path), Vec::<String>::new(), "at start");
    open(&mut session, &module.join("sub.py"));
    change(&mut session, &module.join("sub.py"), 2, sub("Tool"));
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(reported(&session, &path), ["8 OLS03028: return self.env['lib.tool']._kept() and self.opt_field"]);
    change(&mut session, &module.join("sub.py"), 3, sub("models.Model"));
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(reported(&session, &path), Vec::<String>::new(), "no longer");
}
