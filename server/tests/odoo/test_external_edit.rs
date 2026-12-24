//! A file of Odoo, out of the workspace, is edited: what imports it there is not known, and it is loaded again all the
//! same, when it is edited and when it is closed without saving.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{CreateFilesParams, DeleteFilesParams, FileCreate, FileDelete, DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, FileChangeType, FileEvent, NumberOrString, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::core::symbols::SymbolTable;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

const USER: &str = "from odoo import fields, models


class User(models.Model):
    _name = 'ws_e.user'
    _description = 'User'

    partner_id = fields.Many2one('res.partner')

    def use(self):
        self.env['res.partner']._address_fields()
        self.env['res.partner']._address_fields(1)
        return self.partner_id.name
";

fn codes(session: &SessionInfo, file: &Path) -> Vec<(u32, String)> {
    let info = session.file_mgr().get_file_info(&file.sanitize()).expect("the file is read");
    let (_, diagnostics, _) = FileInfo::lsp_diagnostics(session, info).unwrap();
    diagnostics.into_iter().map(|d| match d.code {
        Some(NumberOrString::String(code)) => (d.range.start.line + 1, code),
        code => panic!("{code:?}"),
    }).collect()
}

#[test]
fn test_edit_of_a_file_out_of_the_workspace() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_e");
    fs::create_dir_all(&module).unwrap();
    for (file, content) in [("__manifest__.py", "{'name': 'ws_e', 'depends': ['base']}\n"), ("__init__.py", "from . import user\n"), ("user.py", USER)] {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let user = module.join("user.py");
    assert_eq!(codes(&session, &user), [(12, S!("OLS01007"))], "at start");

    let models = Path::new(&std::env::var("COMMUNITY_PATH").unwrap()).join("odoo").join("addons").join("base").join("models");
    let partner = models.join("res_partner.py");
    let uri = FileMgr::pathname2uri(&partner.sanitize());
    let text = fs::read_to_string(&partner).unwrap();
    let edited = text.replacen("def _address_fields(self):", "def _address_fields(self, extra):", 1);
    assert_ne!(text, edited);
    for round in 0..2 {
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: text.clone() },
        });
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version: 2 },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: edited.clone() }],
        });
        assert_eq!(codes(&session, &user), [(11, S!("OLS01007"))], "edited, round {round}");
        Odoo::handle_did_close(&mut session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri: uri.clone() } });
        assert_eq!(codes(&session, &user), [(12, S!("OLS01007"))], "closed, round {round}");
    }
}

const EXTERNAL: &[(&str, &str)] = &[
    ("ext/e/__manifest__.py", "{'name': 'e', 'depends': ['base'], 'data': ['v.xml']}\n"),
    ("ext/e/__init__.py", "from . import models\n"),
    ("ext/e/models/__init__.py", "from . import m1\n"),
    ("ext/e/models/m1.py", "from odoo import fields, models\n\n\nclass M1(models.Model):\n    _name = 'e.m1'\n    _description = 'M'\n\n    mark = fields.Char()\n"),
    ("ext/e/v.xml", "<odoo><record id=\"x1\" model=\"res.partner\"><field name=\"name\">x</field></record></odoo>\n"),
    ("ws/g/__manifest__.py", "{'name': 'g', 'depends': ['e'], 'data': ['x.xml', 'v.xml']}\n"),
    ("ws/g/__init__.py", "from . import m\n"),
    ("ws/g/m.py", "from odoo import fields, models\n\n\nclass G(models.Model):\n    _inherit = 'e.m1'\n\n    more = fields.Char(related='mark')\n"),
    ("ws/g/x.xml", "<odoo><record id=\"w1\" model=\"res.partner\"><field name=\"name\">x</field></record></odoo>\n"),
    ("ws/g/v.xml", "<odoo><record id=\"y\" model=\"res.partner\"><field name=\"parent_id\" ref=\"e.x1\"/></record>\n\
        <record id=\"z\" model=\"res.partner\"><field name=\"parent_id\" ref=\"w1\"/></record></odoo>\n"),
];

/// Files of a module out of the workspace, which the modules of the workspace need, are deleted and created, opened,
/// edited and closed: what they declare is known after that. An XML id that is removed is known no more.
#[test]
fn test_files_out_of_the_workspace() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for (file, content) in EXTERNAL {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let (model, data) = (root.join("ws/g/m.py"), root.join("ws/g/v.xml"));
    let uri = |file: &str| FileMgr::pathname2uri(&root.join(file).sanitize());
    let text = |file: &str| EXTERNAL.iter().find(|(name, _)| *name == file).unwrap().1.to_string();
    let found = |session: &SessionInfo, file: &Path| -> Vec<String> { codes(session, file).into_iter().map(|(_, code)| code).collect() };
    assert_eq!((found(&session, &model), found(&session, &data)), (vec![], vec![]), "at start");
    let event = |session: &mut SessionInfo, file: &str, typ: FileChangeType| {
        Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: uri(file), typ }] });
        BuildScheduler::process_rebuilds(session, false);
    };
    for file in ["ext/e/models/m1.py", "ext/e/models/__init__.py", "ext/e/v.xml"] {
        fs::remove_file(root.join(file)).unwrap();
        event(&mut session, file, FileChangeType::DELETED);
        // what names an id of a module out of the workspace is not validated again
        assert!(file.ends_with(".xml") || !found(&session, &model).is_empty(), "{file} deleted");
        fs::write(root.join(file), text(file)).unwrap();
        event(&mut session, file, FileChangeType::CREATED);
        assert_eq!((found(&session, &model), found(&session, &data)), (vec![], vec![]), "{file} created again");
    }
    // `unsaved`: the text of the editor is not that of the disk
    for (files, unsaved) in [(&["ext/e/v.xml"][..], true), (&["ext/e/__init__.py", "ext/e/v.xml"], true), (&["ext/e/__init__.py", "ext/e/v.xml"], false), (&["ext/e/__manifest__.py", "ext/e/v.xml"], false)] {
        for round in 0..2 {
            for file in files {
                let edited = text(file) + &"\n".repeat(1 - round);
                if !unsaved {
                    fs::write(root.join(file), &edited).unwrap();
                }
                Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
                    text_document: TextDocumentItem { uri: uri(file), language_id: S!("x"), version: 1, text: edited },
                });
            }
            for file in files {
                Odoo::handle_did_close(&mut session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri: uri(file) } });
            }
            BuildScheduler::process_rebuilds(&mut session, false);
            assert_eq!((found(&session, &model), found(&session, &data)), (vec![], vec![]), "{files:?} closed, unsaved {unsaved}, round {round}");
        }
    }
    // an id of a module of the workspace that is gone
    let file = "ws/g/x.xml";
    for (new, unknown) in [(text(file).replace("w1", "w2"), vec![S!("OLS05001")]), (text(file), vec![])] {
        fs::write(root.join(file), &new).unwrap();
        event(&mut session, file, FileChangeType::CHANGED);
        assert_eq!(found(&session, &data), unknown, "{new}");
    }
}

const TEST_CLASSES: &[(&str, &str)] = &[
    ("ext/e/__manifest__.py", "{'name': 'e', 'depends': ['base']}\n"),
    ("ext/e/__init__.py", ""),
    ("ext/e/tests/__init__.py", "from . import common, test_sub\n"),
    ("ext/e/tests/common.py", "from odoo.tests import TransactionCase\n\n\nclass Common(TransactionCase):\n    @classmethod\n    def setUpClass(cls):\n\
        \x20       super().setUpClass()\n        cls.partner_b = cls.env['res.partner'].create({'name': 'b'})\n"),
    ("ext/e/tests/test_sub.py", "from .common import Common\n\n\nclass TestSub(Common):\n    @classmethod\n    def setUpClass(cls):\n\
        \x20       super().setUpClass()\n        cls.other = cls.partner_b\n\n    def test_other(self):\n        self.other.write({})\n"),
    ("ws/g/__manifest__.py", "{'name': 'g', 'depends': ['e']}\n"),
    ("ws/g/__init__.py", ""),
];

/// `cls.other = cls.partner_b` in a test class out of the workspace, where `partner_b` is assigned by the `setUpClass`
/// of a base class: the methods of the base class are evaluated again (as when modules are loaded), the file of the
/// subclass is not (out of the workspace, it records no dependency), and `other` is still a partner.
#[test]
fn test_attribute_of_a_base_class_evaluated_again() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for (file, content) in TEST_CLASSES {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let text = |file: &str| TEST_CLASSES.iter().find(|(name, _)| *name == file).unwrap().1.to_string();
    let (common, sub) = ("ext/e/tests/common.py", "ext/e/tests/test_sub.py");
    let uri = |file: &str| FileMgr::pathname2uri(&root.join(file).sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri(sub), language_id: S!("python"), version: 1, text: text(sub) },
    });
    BuildScheduler::process_rebuilds(&mut session, false);
    let hover = |session: &mut SessionInfo| {
        let path = root.join(sub).sanitize();
        let file_info = session.file_mgr().get_file_info(&path).expect("the file is read");
        let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).expect("the file is loaded");
        // `partner_b` of `cls.other = cls.partner_b`, then `other` of `self.other.write({})`
        [(7, 27), (10, 14)].map(|(line, character)| {
            crate::common::get_hover_markdown(session, file_symbol, file_info, line, character).expect("hover")
        })
    };
    let start = hover(&mut session);
    assert!(start[0].contains("partner_b: res.partner") && start[1].contains("other: res.partner"), "at start: {start:?}");
    for round in 0..2 {
        let file = SyncOdoo::get_symbol_of_opened_file(&mut session, &root.join(common)).expect("the file of the base class");
        SymbolTable::invalidate_sub_functions(&mut session, file);
        BuildScheduler::process_rebuilds(&mut session, false);
        assert_eq!(hover(&mut session), start, "round {round}");
    }
}

const WORKSPACE: &[(&str, &str)] = &[
    ("e/__manifest__.py", "{'name': 'e', 'depends': ['base'], 'data': ['v.xml']}\n"),
    ("e/__init__.py", "from . import models\nfrom . import lib\nfrom .lib.util import helper\n"),
    ("e/models/__init__.py", "from . import a\nfrom . import b\n"),
    ("e/models/a.py", "from odoo import fields, models\nfrom ..lib.util import helper\n\n\nclass A(models.Model):\n    _name = 'e.a'\n    _description = 'A'\n\n\
        \x20   mark = fields.Char()\n    b_id = fields.Many2one('e.b')\n\n    def use(self):\n        return helper(1).one(2)\n"),
    ("e/models/b.py", "from odoo import fields, models\n\n\nclass B(models.Model):\n    _name = 'e.b'\n    _description = 'B'\n\n    code = fields.Char()\n"),
    ("e/lib/__init__.py", "from . import util\n"),
    ("e/lib/util.py", "class U:\n    def one(self, a): ...\n\n\ndef helper(x) -> U: ...\n"),
    ("e/v.xml", "<odoo><record id=\"x1\" model=\"e.b\"><field name=\"code\">x</field></record></odoo>\n"),
    ("g/__manifest__.py", "{'name': 'g', 'depends': ['e'], 'data': ['v.xml']}\n"),
    ("g/__init__.py", "from . import m, c, d\n"),
    ("g/m.py", "from odoo import fields, models\nfrom odoo.addons.e.lib.util import helper, U\nfrom odoo.addons.e.models.a import A\n\n\nclass G(models.Model):\n    _inherit = 'e.a'\n\n\
        \x20   more = fields.Char(related='b_id.code')\n\n    def use(self):\n        helper(1).one()\n        return U, A, super().use()\n"),
    ("g/c.py", "from odoo import models\n\n\nclass C(models.Model):\n    _inherit = 'e.b'\n\n    def find(self):\n        return self.search([('nope', '=', 1)])\n"),
    ("g/d.py", "from odoo.addons.e import helper\nhelper(1).one()\n"),
    ("g/v.xml", "<odoo><record id=\"y\" model=\"e.a\"><field name=\"b_id\" ref=\"e.x1\"/><field name=\"nope\">1</field></record></odoo>\n"),
];

/// What is deleted and comes back (another branch is checked out, and the first one again) is found again.
#[test]
fn test_files_deleted_and_created_again() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for (file, content) in WORKSPACE {
        fs::create_dir_all(root.join("ws").join(file).parent().unwrap()).unwrap();
        fs::write(root.join("ws").join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let all = |session: &SessionInfo| -> Vec<(String, u32, String)> {
        WORKSPACE.iter().flat_map(|(file, _)| {
            let found = session.file_mgr().get_file_info(&root.join("ws").join(file).sanitize()).and_then(|info| FileInfo::lsp_diagnostics(session, info));
            found.map(|(_, diagnostics, _)| diagnostics).unwrap_or_default().into_iter().map(|d| match d.code {
                Some(NumberOrString::String(code)) => (file.to_string(), d.range.start.line + 1, code),
                code => panic!("{code:?}"),
            }).collect::<Vec<_>>()
        }).collect()
    };
    for (file, text) in WORKSPACE.iter().filter(|(file, _)| file.starts_with("g/")) {
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&root.join("ws").join(file).sanitize()), language_id: S!("python"), version: 1, text: text.to_string() },
        });
    }
    BuildScheduler::process_rebuilds(&mut session, false);
    let start = all(&session);
    let expected = [("g/m.py", 12, "OLS01007"), ("g/c.py", 8, "OLS03011"), ("g/d.py", 2, "OLS01007"), ("g/v.xml", 1, "OLS05057")];
    assert_eq!(start.iter().map(|(file, line, code)| (file.as_str(), *line, code.as_str())).collect::<Vec<_>>(), expected);
    let event = |session: &mut SessionInfo, path: &Path, typ: FileChangeType| {
        Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&path.sanitize()), typ }] });
        BuildScheduler::process_rebuilds(session, false);
    };
    let mut wrong = vec![];
    for file in ["e/lib/util.py", "e/models/a.py", "e/models/b.py", "e/models/__init__.py", "e/lib/__init__.py", "e/__init__.py", "e/__manifest__.py", "e/v.xml", "e/models", "e/lib", "e"] {
        let (path, away) = (root.join("ws").join(file), root.join("away"));
        fs::rename(&path, &away).unwrap();
        event(&mut session, &path, FileChangeType::DELETED);
        let lost = all(&session);
        fs::rename(&away, &path).unwrap();
        event(&mut session, &path, FileChangeType::CREATED);
        let back = all(&session);
        // without its `__init__.py`, `lib` is a namespace package that has the same file
        if (lost == start) != (file == "e/lib/__init__.py") || back != start {
            wrong.push(format!("{file}: {back:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// XML ids that Python code creates (`ir.model.data`, `_update_xmlids`): the files that name them are validated again
/// when they come and go.
#[test]
fn test_xml_ids_given_by_code() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let module = root.join("tmod");
    let creating = "def f(self):\n    self.env['ir.model.data'].create({'module': 'tmod', 'name': 'a1', 'model': 'res.partner', 'res_id': 1})\n\
        \x20   self.env['ir.model.data']._update_xmlids([{'xml_id': 'tmod.b1', 'record': self}])\n";
    let files = [
        ("__manifest__.py", "{'name': 'tmod', 'depends': ['base'], 'data': ['d.xml']}\n".to_string()),
        ("__init__.py", "from . import m, u\n".to_string()),
        ("m.py", "x = 1\n".to_string()),
        ("u.py", "from odoo import models\n\n\nclass W(models.Model):\n    _name = 'w.w'\n    _description = 'W'\n\n    def g(self):\n\
            \x20       return self.env.ref('tmod.a1'), self.env.ref('tmod.b1'), self.env.ref('tmod.zz')\n".to_string()),
        ("d.xml", "<odoo>\n<record id='x' model='res.partner'><field name='parent_id' ref='tmod.a1'/></record>\n\
            <record id='x2' model='res.partner'><field name='parent_id' ref='tmod.b1'/></record>\n</odoo>\n".to_string()),
    ];
    fs::create_dir_all(&module).unwrap();
    for (file, content) in &files {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let found = |session: &SessionInfo| -> (usize, usize) {
        let count = |file: &str| codes(session, &module.join(file)).into_iter().filter(|(_, code)| code == "OLS05001").count();
        (count("u.py"), count("d.xml"))
    };
    assert_eq!(found(&session), (3, 2), "at start");
    let uri = FileMgr::pathname2uri(&module.join("m.py").sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!("x = 1\n") },
    });
    for (version, text, expected) in [(2, creating, (1, 0)), (3, "x = 1\n", (3, 2)), (4, creating, (1, 0))] {
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.to_string() }],
        });
        BuildScheduler::process_rebuilds(&mut session, false);
        assert_eq!(found(&session), expected, "{text}");
    }
}

/// Files with names that are not UTF-8, in the globs of the assets of a manifest, are no files of the module.
#[cfg(unix)]
#[test]
fn test_names_that_are_not_utf8() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_u");
    let src = module.join("static").join("src");
    fs::create_dir_all(src.join(OsStr::from_bytes(b"dir\xff"))).unwrap();
    fs::write(module.join("__manifest__.py"), "{'name': 'ws_u', 'depends': ['base'], 'assets': {'web.assets_backend': ['ws_u/static/src/**/*']}}\n").unwrap();
    fs::write(module.join("__init__.py"), "from . import models\n").unwrap();
    fs::write(module.join("models.py"), USER.replace("ws_e", "ws_u")).unwrap();
    for name in [&b"a\xff.js"[..], b"a\xff.xml", b"dir\xff/b.js", b"c.js"] {
        fs::write(src.join(OsStr::from_bytes(name)), "").unwrap();
    }
    fs::write(module.join(OsStr::from_bytes(b"m\xff.py")), "").unwrap();
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let session = crate::common::create_init_session(&mut odoo, config);
    assert_eq!(codes(&session, &module.join("models.py")), [(12, S!("OLS01007"))]);
}

/// A file out of the workspace is not validated: a request to validate it again (a model of a module that is loaded
/// asks it of the files that use the model) leaves its dependents of the workspace as they are, which a change of what
/// it declares does not.
#[test]
fn test_validation_of_a_file_out_of_the_workspace() {
    use odoo_ls_server::constants::{BuildStatus, BuildSteps};
    use odoo_ls_server::core::symbols::SymbolTable;
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for (file, content) in [
        ("ext/e2/__manifest__.py", "{'name': 'e2', 'depends': ['base']}\n"),
        ("ext/e2/__init__.py", "from . import lib\n"),
        ("ext/e2/lib.py", "class U:\n    def one(self, a): ...\n"),
        ("ws/g2/__manifest__.py", "{'name': 'g2', 'depends': ['e2']}\n"),
        ("ws/g2/__init__.py", "from . import m\n"),
        ("ws/g2/m.py", "from odoo.addons.e2.lib import U\n\n\ndef use():\n    return U().one()\n"),
    ] {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let m = root.join("ws/g2/m.py");
    assert_eq!(codes(&session, &m), [(5, S!("OLS01007"))], "at start");
    let file = |session: &mut SessionInfo, path: &str| {
        odoo_ls_server::core::odoo::SyncOdoo::get_symbol_of_opened_file(session, &root.join(path)).expect("the file")
    };
    let (lib, user) = (file(&mut session, "ext/e2/lib.py"), file(&mut session, "ws/g2/m.py"));
    assert!(!session.st().in_workspace(lib.into()) && session.st().in_workspace(user.into()));
    assert_eq!(session.st().build_status(user.into(), BuildSteps::VALIDATION), BuildStatus::DONE);
    SymbolTable::invalidate(&mut session, lib, BuildSteps::VALIDATION);
    assert_eq!(session.st().build_status(user.into(), BuildSteps::VALIDATION), BuildStatus::DONE, "its validation is not reset");
    assert!(!BuildScheduler::is_queued(&session, user), "nor queued");
    SymbolTable::invalidate(&mut session, lib, BuildSteps::ARCH_EVAL);
    assert!(BuildScheduler::is_queued(&session, user), "what it declares may have changed");
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(codes(&session, &m), [(5, S!("OLS01007"))], "built again");
}

/// Names imported with `*` from a file that imports them from another one (`from .c import *` where c has `from .b
/// import helper as h2`): when the import of b stops giving the name, the file that imported it with `*` is validated
/// again, as one that imports it by its name is.
#[test]
fn test_names_imported_with_star_through_imports() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let b_text = "from .a import helper\n";
    for (file, content) in [
        ("ws/g3/__manifest__.py", "{'name': 'g3', 'depends': ['base']}\n"),
        ("ws/g3/__init__.py", "from . import a, b, c, d\n"),
        ("ws/g3/a.py", "class U:\n    def one(self, a): ...\n\n\ndef helper(x) -> U: ...\n"),
        ("ws/g3/b.py", b_text),
        ("ws/g3/c.py", "from .b import helper as h2\n"),
        ("ws/g3/d.py", "from .c import *\nh2(1).one()\n"),
    ] {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let d = root.join("ws/g3/d.py");
    assert_eq!(codes(&session, &d), [(2, S!("OLS01007"))], "at start");
    let uri = FileMgr::pathname2uri(&root.join("ws/g3/b.py").sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!(b_text) },
    });
    for (version, text, expected) in [(2, "", vec![]), (3, b_text, vec![(2, S!("OLS01007"))])] {
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: S!(text) }],
        });
        assert_eq!(codes(&session, &d), expected, "b.py is {text:?}");
    }
}

/// A file out of the workspace that its package imports with `*` (as `odoo/tools/__init__.py` imports `misc`) is
/// edited: the package, loaded again with it, gives its names again, also those the file gives after the edit.
#[test]
fn test_edit_of_a_file_a_package_imports_with_star() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let util_text = "class U:\n    def one(self, a): ...\n\n\ndef helper(x) -> U: ...\n";
    for (file, content) in [
        ("ext/e3/__manifest__.py", "{'name': 'e3', 'depends': ['base']}\n"),
        ("ext/e3/__init__.py", "from . import lib\n"),
        ("ext/e3/lib/__init__.py", "from .util import *\n"),
        ("ext/e3/lib/util.py", util_text),
        ("ws/g4/__manifest__.py", "{'name': 'g4', 'depends': ['e3']}\n"),
        ("ws/g4/__init__.py", "from . import m\n"),
        ("ws/g4/m.py", "from odoo.addons.e3.lib import helper, U\n\n\ndef use():\n    return helper(1).one(), U()\n"),
    ] {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let m = root.join("ws/g4/m.py");
    assert_eq!(codes(&session, &m), [(5, S!("OLS01007"))], "at start");
    let uri = FileMgr::pathname2uri(&root.join("ext/e3/lib/util.py").sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!(util_text) },
    });
    for (version, text, expected) in [
        (2, util_text.replace("def one(self, a)", "def one(self)"), vec![]),
        (3, util_text.replace("def helper(", "def helper2("), vec![(1, S!("OLS02001"))]),
        (4, S!(util_text), vec![(5, S!("OLS01007"))]),
    ] {
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.clone() }],
        });
        assert_eq!(codes(&session, &m), expected, "util.py is {text:?}");
    }
}

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (file, content) in files {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
}

fn watched(session: &mut SessionInfo, path: &Path, typ: FileChangeType) {
    Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&path.sanitize()), typ }] });
    BuildScheduler::process_rebuilds(session, false);
}

/// A cycle of `*` imports (`a` imports `b`, `b` imports `c`, `c` imports `a`), entered by the package: Python gives the
/// package the names of the three files, whatever file of the cycle changes, is deleted or created again, in the
/// workspace and out of it (where what files import is not kept).
#[test]
fn test_cycle_of_star_imports() {
    for addon in ["ws", "ext"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let lib = |file: &str| format!("{addon}/g5{}/lib/{file}", if addon == "ext" { "e" } else { "" });
        let package = if addon == "ext" { "g5e" } else { "g5" };
        let files = [
            (lib("__init__.py"), S!("from .a import *\n")),
            (lib("a.py"), S!("from .b import *\n\n\ndef fa(x, y): ...\n")),
            (lib("b.py"), S!("from .c import *\n\n\ndef fb(x, y): ...\n")),
            (lib("c.py"), S!("from .a import *\n\n\ndef fc(x, y): ...\n")),
            (lib("../__init__.py"), S!("from . import lib\n")),
            (lib("../__manifest__.py"), format!("{{'name': '{package}', 'depends': ['base']}}\n")),
            (S!("ws/g6/__manifest__.py"), format!("{{'name': 'g6', 'depends': ['{package}']}}\n")),
            (S!("ws/g6/__init__.py"), S!("from . import m\n")),
            (S!("ws/g6/m.py"), format!("from odoo.addons.{package}.lib import fa, fb, fc\nfa(1)\nfb(1)\nfc(1)\n")),
        ];
        write_files(&root, &files.iter().map(|(file, content)| (file.as_str(), content.as_str())).collect::<Vec<_>>());
        let (mut odoo, mut config) = crate::common::setup_server(true);
        let paths: Vec<String> = if addon == "ext" { vec![root.join("ext").sanitize(), root.join("ws").sanitize()] } else { vec![root.join("ws").sanitize()] };
        config.set_string_list(ConfigKey::AddonsPaths, paths);
        odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
        let mut session = crate::common::create_init_session(&mut odoo, config);
        let m = root.join("ws/g6/m.py");
        let all = vec![(2, S!("OLS01007")), (3, S!("OLS01007")), (4, S!("OLS01007"))];
        assert_eq!(codes(&session, &m), all, "{addon}: at start");
        let mut wrong = vec![];
        let c = root.join(lib("c.py"));
        let c_text = fs::read_to_string(&c).unwrap();
        for (step, text) in [("fc(x)", c_text.replace("fc(x, y)", "fc(x)")), ("back", c_text.clone())] {
            fs::write(&c, &text).unwrap();
            watched(&mut session, &c, FileChangeType::CHANGED);
            let expected = if step == "back" { all.clone() } else { all[..2].to_vec() };
            if codes(&session, &m) != expected {
                wrong.push(format!("{addon}: c.py {step}: {:?}", codes(&session, &m)));
            }
        }
        for file in ["b.py", "a.py"] {
            let (path, away) = (root.join(lib(file)), root.join("away"));
            fs::rename(&path, &away).unwrap();
            watched(&mut session, &path, FileChangeType::DELETED);
            fs::rename(&away, &path).unwrap();
            watched(&mut session, &path, FileChangeType::CREATED);
            if codes(&session, &m) != all {
                wrong.push(format!("{addon}: {file} deleted and created again: {:?}", codes(&session, &m)));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}

/// A file two `*` imports down a package out of the workspace (as `odoo/tools/cache.py` under `misc.py`) is deleted
/// and created again: the package gives its names again.
#[test]
fn test_file_deleted_two_star_imports_down() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    write_files(&root, &[
        ("ext/e7/__manifest__.py", "{'name': 'e7', 'depends': ['base']}\n"),
        ("ext/e7/__init__.py", "from . import lib\n"),
        ("ext/e7/lib/__init__.py", "from .mid import *\n"),
        ("ext/e7/lib/mid.py", "from .leaf import *\n\n\ndef midfun(a, b): ...\n"),
        ("ext/e7/lib/leaf.py", "def helper(a, b): ...\n"),
        ("ws/g7/__manifest__.py", "{'name': 'g7', 'depends': ['e7']}\n"),
        ("ws/g7/__init__.py", "from . import m\n"),
        ("ws/g7/m.py", "from odoo.addons.e7.lib import helper, midfun\nhelper(1)\nmidfun(1)\n"),
    ]);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let m = root.join("ws/g7/m.py");
    let all = vec![(2, S!("OLS01007")), (3, S!("OLS01007"))];
    assert_eq!(codes(&session, &m), all, "at start");
    let (leaf, away) = (root.join("ext/e7/lib/leaf.py"), root.join("away"));
    fs::rename(&leaf, &away).unwrap();
    watched(&mut session, &leaf, FileChangeType::DELETED);
    let mut lost = codes(&session, &m);
    lost.sort();
    assert_eq!(lost, [(1, S!("OLS02001")), (3, S!("OLS01007"))], "leaf.py deleted");
    fs::rename(&away, &leaf).unwrap();
    watched(&mut session, &leaf, FileChangeType::CREATED);
    assert_eq!(codes(&session, &m), all, "leaf.py created again");
}

/// A file open in the editor is deleted on the disk, then closed: what imports it sees that it is gone.
#[test]
fn test_open_file_deleted_then_closed() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let k_text = "def kfun(a, b): ...\n";
    write_files(&root, &[
        ("ws/g8/__manifest__.py", "{'name': 'g8', 'depends': ['base']}\n"),
        ("ws/g8/__init__.py", "from . import k, m\n"),
        ("ws/g8/k.py", k_text),
        ("ws/g8/m.py", "from .k import kfun\nkfun(1)\n"),
    ]);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let (k, m) = (root.join("ws/g8/k.py"), root.join("ws/g8/m.py"));
    assert_eq!(codes(&session, &m), [(2, S!("OLS01007"))], "at start");
    let uri = FileMgr::pathname2uri(&k.sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!(k_text) },
    });
    fs::remove_file(&k).unwrap();
    watched(&mut session, &k, FileChangeType::DELETED);
    Odoo::handle_did_close(&mut session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri } });
    assert_eq!(codes(&session, &m), [(1, S!("OLS02001"))], "k.py deleted and closed");
}

/// A file open in the editor that its module does not import (a new file, not yet in `__init__.py`) is validated again
/// when what it imports changes.
#[test]
fn test_open_file_its_module_does_not_import() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let lib_text = "def deep(a, b): ...\n";
    let n_text = "from .lib import *\ndeep(1)\n";
    write_files(&root, &[
        ("ws/g9/__manifest__.py", "{'name': 'g9', 'depends': ['base']}\n"),
        ("ws/g9/__init__.py", ""),
        ("ws/g9/lib/__init__.py", lib_text),
        ("ws/g9/n.py", n_text),
    ]);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let (lib, n) = (root.join("ws/g9/lib/__init__.py"), root.join("ws/g9/n.py"));
    for (path, text) in [(&n, n_text), (&lib, lib_text)] {
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path.sanitize()), language_id: S!("python"), version: 1, text: S!(text) },
        });
    }
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(codes(&session, &n), [(2, S!("OLS01007"))], "at start");
    let uri = FileMgr::pathname2uri(&lib.sanitize());
    for (version, text, expected) in [(2, S!("def deep(a): ...\n"), vec![]), (3, S!(lib_text), vec![(2, S!("OLS01007"))])] {
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.clone() }],
        });
        BuildScheduler::process_rebuilds(&mut session, false);
        assert_eq!(codes(&session, &n), expected, "lib is {text:?}");
    }
}

/// `a` and `b` import each other with `*`, the module imports `a` first: `b` runs while `a` has no names yet, as Python
/// runs it, also after an edit of `a`.
#[test]
fn test_cycle_of_two_star_imports_edited() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let a_text = "from .b import *\n\n\ndef helper(x, y): ...\n";
    write_files(&root, &[
        ("ws/g10/__manifest__.py", "{'name': 'g10', 'depends': ['base']}\n"),
        ("ws/g10/__init__.py", "from . import a, b, c\n"),
        ("ws/g10/a.py", a_text),
        ("ws/g10/b.py", "from .a import *\nZ = 1\n"),
        ("ws/g10/c.py", "from .b import helper, Z  # noqa: F401\n"),
    ]);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let c = root.join("ws/g10/c.py");
    assert_eq!(codes(&session, &c), [(1, S!("OLS02001"))], "at start");
    let uri = FileMgr::pathname2uri(&root.join("ws/g10/a.py").sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!(a_text) },
    });
    for (version, text) in [(2, a_text.replace("helper(x, y)", "helper(x)")), (3, S!(a_text))] {
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.clone() }],
        });
        BuildScheduler::process_rebuilds(&mut session, false);
        assert_eq!(codes(&session, &c), [(1, S!("OLS02001"))], "a.py is {text:?}");
    }
}

fn edit_open_file(session: &mut SessionInfo, path: &Path, version: i32, text: &str) {
    Odoo::handle_did_change(session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&path.sanitize()), version },
        content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: S!(text) }],
    });
    BuildScheduler::process_rebuilds(session, false);
}

/// Files open in the editor that their module does not import (new files, not yet in an `__init__.py`) keep their
/// analysis when the `__init__.py` of their package or the manifest of their module changes, in the editor or on the
/// disk, and after their next edit.
#[test]
fn test_open_files_their_module_does_not_import_after_an_edit_of_the_module() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let init_text = "from . import utils, models\n";
    let new_text = "from .utils import compute_discount\ncompute_discount(1)\n";
    let new2_text = "from ..utils import compute_discount\ncompute_discount(1)\n";
    write_files(&root, &[
        ("ws/g11/__manifest__.py", "{'name': 'g11', 'depends': ['base']}\n"),
        ("ws/g11/__init__.py", init_text),
        ("ws/g11/utils.py", "def compute_discount(amount, rate): ...\n"),
        ("ws/g11/models/__init__.py", "from . import partner\n"),
        ("ws/g11/models/partner.py", ""),
        ("ws/g11/new.py", new_text),
        ("ws/g11/models/new2.py", new2_text),
    ]);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let opened = [(root.join("ws/g11/new.py"), new_text), (root.join("ws/g11/models/new2.py"), new2_text)];
    let init = root.join("ws/g11/__init__.py");
    for (path, text) in opened.iter().map(|(path, text)| (path, *text)).chain([(&init, init_text)]) {
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path.sanitize()), language_id: S!("python"), version: 1, text: S!(text) },
        });
    }
    BuildScheduler::process_rebuilds(&mut session, false);
    let expected = vec![(2, S!("OLS01007"))];
    let mut wrong = vec![];
    for (path, _) in &opened {
        if codes(&session, path) != expected {
            wrong.push(format!("at start: {}: {:?}", path.display(), codes(&session, path)));
        }
    }
    for (step, change) in ["__init__.py in the editor", "__manifest__.py on the disk", "models/__init__.py on the disk"].into_iter().enumerate() {
        let version = step as i32 + 2;
        match step {
            0 => edit_open_file(&mut session, &init, 2, &format!("{init_text}# a comment\n")),
            1 => {
                let manifest = root.join("ws/g11/__manifest__.py");
                fs::write(&manifest, "{'name': 'g11', 'version': '1.0', 'depends': ['base']}\n").unwrap();
                watched(&mut session, &manifest, FileChangeType::CHANGED);
            }
            _ => {
                let models = root.join("ws/g11/models/__init__.py");
                fs::write(&models, "from . import partner\n# a comment\n").unwrap();
                watched(&mut session, &models, FileChangeType::CHANGED);
            }
        }
        for (path, text) in &opened {
            if codes(&session, path) != expected {
                wrong.push(format!("{change}: {}: {:?}", path.display(), codes(&session, path)));
            }
            edit_open_file(&mut session, path, version, &format!("{text}# edit {version}\n"));
            if codes(&session, path) != expected {
                wrong.push(format!("{change}, then the file edited: {}: {:?}", path.display(), codes(&session, path)));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A file that an open file imports, where the module of the open file does not import it, is deleted and created
/// again on the disk (as a switch of branch does): the open file has the analysis it had, also after its next edit.
#[test]
fn test_file_an_open_file_imports_deleted_and_created_again() {
    let mut wrong = vec![];
    for lib_init in ["from .util import *\n", "from .util import deep\n"] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let n2_text = "from .lib import deep\ndeep(1)\n";
        write_files(&root, &[
            ("ws/g12/__manifest__.py", "{'name': 'g12', 'depends': ['base']}\n"),
            ("ws/g12/__init__.py", "from . import lib\n"),
            ("ws/g12/lib/__init__.py", lib_init),
            ("ws/g12/lib/util.py", "def deep(a, b): ...\n"),
            ("ws/g12/n2.py", n2_text),
        ]);
        let (mut odoo, mut config) = crate::common::setup_server(true);
        config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
        odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
        let mut session = crate::common::create_init_session(&mut odoo, config);
        let n2 = root.join("ws/g12/n2.py");
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&n2.sanitize()), language_id: S!("python"), version: 1, text: S!(n2_text) },
        });
        BuildScheduler::process_rebuilds(&mut session, false);
        let expected = vec![(2, S!("OLS01007"))];
        if codes(&session, &n2) != expected {
            wrong.push(format!("{lib_init:?}: at start: {:?}", codes(&session, &n2)));
        }
        let (util, away) = (root.join("ws/g12/lib/util.py"), root.join("away"));
        fs::rename(&util, &away).unwrap();
        watched(&mut session, &util, FileChangeType::DELETED);
        fs::rename(&away, &util).unwrap();
        watched(&mut session, &util, FileChangeType::CREATED);
        if codes(&session, &n2) != expected {
            wrong.push(format!("{lib_init:?}: util.py created again: {:?}", codes(&session, &n2)));
        }
        edit_open_file(&mut session, &n2, 2, &format!("{n2_text}# an edit\n"));
        if codes(&session, &n2) != expected {
            wrong.push(format!("{lib_init:?}: util.py created again, n2.py edited: {:?}", codes(&session, &n2)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The directory of a module that another one depends on is deleted with one event for the directory (as an editor
/// deletes a folder): the module that uses it sees at once that its model and XML ids are gone, as it does when
/// every file of the module is deleted.
#[test]
fn test_module_directory_deleted() {
    let mut wrong = vec![];
    for (scope, open) in [("all", false), ("all", true), ("dependencies", false), ("dependencies", true)] {
        let temp = TempDir::new().unwrap();
        let root = fs::canonicalize(temp.path()).unwrap();
        let m_text = "from odoo import models\n\n\nclass P(models.Model):\n    _inherit = 'res.partner'\n\n    def g(self):\n        self.env['x.t3'].search([('zz', '=', 1)])\n        self.env.ref('tmod3.rec_d')\n";
        write_files(&root, &[
            ("ws/tmod3/__manifest__.py", "{'name': 't3', 'depends': ['base'], 'data': ['data/d.xml']}\n"),
            ("ws/tmod3/__init__.py", "from . import models\n"),
            ("ws/tmod3/models/__init__.py", "from . import t\n"),
            ("ws/tmod3/models/t.py", "from odoo import models, fields\n\n\nclass T(models.Model):\n    _name = 'x.t3'\n    _description = 't'\n\n    a = fields.Char()\n"),
            ("ws/tmod3/data/d.xml", "<odoo>\n<record id='rec_d' model='res.partner'><field name='name'>d</field></record>\n</odoo>\n"),
            ("ws/tmod2/__manifest__.py", "{'name': 't2', 'depends': ['tmod3']}\n"),
            ("ws/tmod2/__init__.py", "from . import m\n"),
            ("ws/tmod2/m.py", m_text),
        ]);
        let (mut odoo, mut config) = crate::common::setup_server(true);
        config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
        config.set_str(ConfigKey::ModulesScope, S!(scope));
        odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
        let mut session = crate::common::create_init_session(&mut odoo, config);
        let m = root.join("ws/tmod2/m.py");
        if open {
            Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
                text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&m.sanitize()), language_id: S!("python"), version: 1, text: S!(m_text) },
            });
            BuildScheduler::process_rebuilds(&mut session, false);
        }
        if codes(&session, &m) != [(8, S!("OLS03011"))] {
            wrong.push(format!("{scope}, open {open}: at start: {:?}", codes(&session, &m)));
        }
        let (dir, away) = (root.join("ws/tmod3"), root.join("away"));
        fs::rename(&dir, &away).unwrap();
        // as the server gets it: the handler processes the rebuilds once
        Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&dir.sanitize()), typ: FileChangeType::DELETED }] });
        let mut after = codes(&session, &m);
        after.sort();
        if after != [(8, S!("OLS03002")), (9, S!("OLS05003"))] {
            wrong.push(format!("{scope}, open {open}: tmod3 deleted: {after:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A test file open in the editor, not yet in `tests/__init__.py`, is added to it: the `tests` package of the module,
/// which no file imports, is loaded again, and its files are files of the module, with their diagnostics.
#[test]
fn test_open_file_added_to_its_package() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let test = |name: &str| format!("from odoo.tests import TransactionCase\nfrom ..models.utils import compute_discount\n\n\nclass T(TransactionCase):\n    def test_x(self):\n        compute_discount(1)\n        self.env['res.partner'].search([('nope_{name}', '=', 1)])\n");
    let (init_text, a_text) = ("from . import test_old\n", test("a"));
    write_files(&root, &[
        ("ws/g13/__manifest__.py", "{'name': 'g13', 'depends': ['base']}\n"),
        ("ws/g13/__init__.py", "from . import models\n"),
        ("ws/g13/models/__init__.py", "from . import utils\n"),
        ("ws/g13/models/utils.py", "def compute_discount(amount, rate): ...\n"),
        ("ws/g13/tests/__init__.py", init_text),
        ("ws/g13/tests/test_old.py", &test("o")),
        ("ws/g13/tests/test_a.py", &a_text),
    ]);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let (init, a) = (root.join("ws/g13/tests/__init__.py"), root.join("ws/g13/tests/test_a.py"));
    for (path, text) in [(&a, a_text.as_str()), (&init, init_text)] {
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path.sanitize()), language_id: S!("python"), version: 1, text: S!(text) },
        });
    }
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(codes(&session, &root.join("ws/g13/tests/test_old.py")), [(7, S!("OLS01007")), (8, S!("OLS03011"))], "test_old.py");
    // not imported, it sees the Odoo of the configuration all the same (`odoo.tests`, the models)
    assert_eq!(codes(&session, &a), [(7, S!("OLS01007")), (8, S!("OLS03011"))], "test_a.py, not imported");
    let added = format!("{init_text}from . import test_a\n");
    edit_open_file(&mut session, &init, 2, &added);
    let module_codes = vec![(7, S!("OLS01007")), (8, S!("OLS03011"))];
    let mut wrong = vec![];
    if codes(&session, &a) != module_codes {
        wrong.push(format!("test_a added in the editor: {:?}", codes(&session, &a)));
    }
    fs::write(&init, &added).unwrap();
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&init.sanitize()), typ: FileChangeType::CHANGED }] });
    if codes(&session, &a) != module_codes {
        wrong.push(format!("tests/__init__.py saved: {:?}", codes(&session, &a)));
    }
    edit_open_file(&mut session, &a, 2, &format!("{a_text}# an edit\n"));
    if codes(&session, &a) != module_codes {
        wrong.push(format!("test_a.py edited: {:?}", codes(&session, &a)));
    }
    // the other files of the package stay files of the module: a change on the disk is seen
    let (old, old_text) = (root.join("ws/g13/tests/test_old.py"), test("o"));
    let fixed = old_text.replace("compute_discount(1)", "compute_discount(1, 2)");
    fs::write(&old, &fixed).unwrap();
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&old.sanitize()), typ: FileChangeType::CHANGED }] });
    if codes(&session, &old) != [(8, S!("OLS03011"))] {
        wrong.push(format!("test_old.py changed on the disk: {:?}", codes(&session, &old)));
    }
    fs::write(&old, &old_text).unwrap();
    Odoo::handle_did_change_watched_files(&mut session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&old.sanitize()), typ: FileChangeType::CHANGED }] });
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&old.sanitize()), language_id: S!("python"), version: 1, text: old_text.clone() },
    });
    edit_open_file(&mut session, &old, 2, &format!("{old_text}# an edit\n"));
    if codes(&session, &old) != module_codes {
        wrong.push(format!("test_old.py opened and edited: {:?}", codes(&session, &old)));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A file open in the editor that its module does not import imports its own module and an addon of another addons
/// path absolutely (`from odoo.addons.g14.lib import deep`): Python gives it the `odoo` of the configuration, whose
/// `odoo.addons` holds the addons paths, as to the files of its module.
#[test]
fn test_open_file_its_module_does_not_import_imports_addons() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let n_text = "from odoo.addons.g14.lib import deep, Z\nfrom odoo.addons.e14 import helpers\ndeep(Z)\nhelpers.h(1)\n";
    write_files(&root, &[
        ("ext/e14/__manifest__.py", "{'name': 'e14', 'depends': ['base']}\n"),
        ("ext/e14/__init__.py", "from . import helpers\n"),
        ("ext/e14/helpers.py", "def h(a, b): ...\n"),
        ("ws/g14/__manifest__.py", "{'name': 'g14', 'depends': ['e14']}\n"),
        ("ws/g14/__init__.py", "from . import lib\n"),
        ("ws/g14/lib/__init__.py", "from .util import *\nZ = 1\n"),
        ("ws/g14/lib/util.py", "def deep(a, b): ...\n"),
        ("ws/g14/n.py", n_text),
    ]);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let n = root.join("ws/g14/n.py");
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&n.sanitize()), language_id: S!("python"), version: 1, text: S!(n_text) },
    });
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(codes(&session, &n), [(3, S!("OLS01007")), (4, S!("OLS01007"))]);
}

/// A script has its own copy of what it imports from beside it: a file deleted is gone for the script too.
#[test]
fn test_deleted_import_of_a_script() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (script, lib) = (root.join("script.py"), root.join("lib.py"));
    let text = "from .lib import helper\n\nhelper()\n";
    fs::write(&script, text).unwrap();
    fs::write(&lib, "def helper():\n    pass\n").unwrap();
    let (mut odoo, config) = crate::common::setup_server(true);
    let mut session = crate::common::create_init_session(&mut odoo, config);
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem {
            uri: FileMgr::pathname2uri(&script.sanitize()),
            language_id: S!("python"),
            version: 1,
            text: S!(text),
        },
    });
    assert_eq!(codes(&session, &script), [], "at start");

    fs::remove_file(&lib).unwrap();
    let uri = FileMgr::pathname2uri(&lib.sanitize()).to_string();
    Odoo::handle_did_delete(&mut session, DeleteFilesParams { files: vec![FileDelete { uri: uri.clone() }] });

    let lines: Vec<u32> = codes(&session, &script).into_iter().map(|(line, _)| line).collect();
    assert_eq!(lines, [1], "the import is not found anymore");

    fs::write(&lib, "def helper():\n    pass\n").unwrap();
    Odoo::handle_did_create(&mut session, CreateFilesParams { files: vec![FileCreate { uri }] });
    assert_eq!(codes(&session, &script), [], "created again");
}

/// The XML ids that Python code creates are still listed when its package stops importing it (the file is there): the
/// file that names one of them is validated without making the dropped file an entry of its own, from within the build.
#[test]
fn test_created_xml_id_of_a_file_no_longer_imported() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let module = root.join("dmod");
    let init = "from . import gen\n";
    let files = [
        ("__manifest__.py", "{'name': 'dmod', 'depends': ['base'], 'data': ['v.xml']}\n"),
        ("__init__.py", init),
        (
            "gen.py",
            "def f(self):\n    self.env['ir.model.data']._update_xmlids([{'xml_id': 'dmod.made', 'record': self}])\n",
        ),
        (
            "v.xml",
            "<odoo>\n<record id=\"x\" model=\"res.partner\">\
             <field name=\"parent_id\" ref=\"dmod.made\"/></record>\n</odoo>\n",
        ),
    ];
    fs::create_dir_all(&module).unwrap();
    for (file, content) in files {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    assert_eq!(codes(&session, &module.join("v.xml")), [], "at start");
    let uri = FileMgr::pathname2uri(&module.join("__init__.py").sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!(init) },
    });

    Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri, version: 2 },
        content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: S!("") }],
    });
    BuildScheduler::process_rebuilds(&mut session, false);

    assert!(session.sync_odoo.entry_point_mgr.custom_entry_points().is_empty(), "no entry is made for gen.py");
}

/// The test classes of `TEST_CLASSES`, a class between `Common` and a test (`Mid`), a test class of the workspace
/// that inherits `Common`, and a file (`tools.py`) that imports a function and a constant of `common.py` without
/// inheriting a class of it, imported by a test class (`test_tool.py`).
const TEST_CHAIN: &[(&str, &str)] = &[
    ("ext/e/__manifest__.py", "{'name': 'e', 'depends': ['base']}\n"),
    ("ext/e/__init__.py", ""),
    ("ext/e/tests/__init__.py", "from . import common, test_sub, mid, test_top, tools, test_tool\n"),
    ("ext/e/tests/common.py", "from odoo.tests import TransactionCase\n\n\nclass Common(TransactionCase):\n    @classmethod\n    def setUpClass(cls):\n\
        \x20       super().setUpClass()\n        cls.partner_b = cls.env['res.partner'].create({'name': 'b'})\n\n\n\
        def helper(env):\n    return env['res.partner']\n\n\nLIMIT = 3\n"),
    ("ext/e/tests/test_sub.py", "from .common import Common\n\n\nclass TestSub(Common):\n    @classmethod\n    def setUpClass(cls):\n\
        \x20       super().setUpClass()\n        cls.other = cls.partner_b\n\n    def test_other(self):\n        self.other.write({})\n"),
    ("ext/e/tests/mid.py", "from .common import Common\n\n\nclass Mid(Common):\n    pass\n"),
    ("ext/e/tests/test_top.py", "from .mid import Mid\n\n\nclass Top(Mid):\n    @classmethod\n    def setUpClass(cls):\n\
        \x20       super().setUpClass()\n        cls.third = cls.partner_b\n\n    def test_third(self):\n        self.third.write({})\n"),
    ("ext/e/tests/test_loose.py", "from .common import Common\n\n\nclass Loose(Common):\n    @classmethod\n    def setUpClass(cls):\n\
        \x20       super().setUpClass()\n        cls.loose = cls.partner_b\n\n    def test_loose(self):\n        self.loose.write({})\n"),
    ("ext/e/tests/tools.py", "from .common import helper, LIMIT\n\n\ndef make(env):\n    return helper(env), LIMIT\n"),
    ("ext/e/tests/test_tool.py", "from .common import Common\nfrom .tools import make\n\nclass TestTool(Common):\n    @classmethod\n    def setUpClass(cls):\n\
        \x20       super().setUpClass()\n        cls.other = cls.partner_b\n\n    def test_other(self):\n        self.other.write({})\n        made = make(self.env)\n"),
    ("ws/g/__manifest__.py", "{'name': 'g', 'depends': ['e']}\n"),
    ("ws/g/__init__.py", ""),
    ("ws/g/tests/__init__.py", "from . import test_ws\n"),
    ("ws/g/tests/test_ws.py", "from odoo.addons.e.tests.common import Common\n\n\nclass TestWs(Common):\n    @classmethod\n    def setUpClass(cls):\n\
        \x20       super().setUpClass()\n        cls.mine = cls.partner_b\n\n    def test_mine(self):\n        self.mine.write({})\n        self.mine._address_fields(1)\n"),
];

/// The hover and the definitions of `partner_b` (line 8) and of the attribute set from it (line 11), in a file written
/// like `test_sub.py`.
fn hover_and_definition(session: &mut SessionInfo, path: &Path) -> Vec<(String, Vec<String>)> {
    let path = path.sanitize();
    let file_info = session.file_mgr().get_file_info(&path).expect("the file is read");
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).expect("the file is loaded");
    [(7, 27), (10, 14)].into_iter().map(|(line, character)| {
        let hover = crate::common::get_hover_markdown(session, file_symbol, file_info, line, character).unwrap_or_default();
        let definitions = crate::common::get_definition_locs(session, file_symbol, file_info, line, character).into_iter()
            .map(|link| format!("{}:{:?}", link.target_uri.path(), link.target_selection_range)).collect();
        (hover, definitions)
    }).collect()
}

fn open_file(session: &mut SessionInfo, path: &Path) {
    Odoo::handle_did_open(session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path.sanitize()), language_id: S!("python"), version: 1, text: fs::read_to_string(path).unwrap() },
    });
    BuildScheduler::process_rebuilds(session, false);
}

/// `common.py`, out of the workspace, is opened and edited twice in the editor (a comment is added at its end), then
/// closed: `check` runs after each step.
fn edit_common(session: &mut SessionInfo, root: &Path, mut check: impl FnMut(&mut SessionInfo, &str)) {
    let common = root.join("ext/e/tests/common.py");
    let text = fs::read_to_string(&common).unwrap();
    let uri = FileMgr::pathname2uri(&common.sanitize());
    open_file(session, &common);
    for round in 0..2 {
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version: round + 2 },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.clone() + &"# edited\n".repeat(round as usize + 1) }],
        });
        BuildScheduler::process_rebuilds(session, false);
        check(session, &format!("edited, round {round}"));
    }
    Odoo::handle_did_close(session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri } });
    BuildScheduler::process_rebuilds(session, false);
    check(session, "closed");
}

fn write_chain() -> (TempDir, std::path::PathBuf) {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    write_files(&root, TEST_CHAIN);
    (temp, root)
}

/// A test class out of the workspace, open in the editor, keeps what its base class (in another file out of the
/// workspace) assigns in `setUpClass` when the file of the base class is edited: `other` is still a partner.
#[test]
fn test_open_subclass_after_an_edit_of_its_base_class() {
    let (_temp, root) = write_chain();
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let sub = root.join("ext/e/tests/test_sub.py");
    open_file(&mut session, &sub);
    let start = hover_and_definition(&mut session, &sub);
    assert!(start[0].0.contains("partner_b: res.partner") && start[1].0.contains("other: res.partner"), "at start: {start:?}");
    assert!(start.iter().all(|(_, definitions)| !definitions.is_empty()), "at start: {start:?}");
    edit_common(&mut session, &root, |session, step| assert_eq!(hover_and_definition(session, &sub), start, "{step}"));
}

/// The same through a class between them: `Top(Mid)`, `Mid(Common)`, only `test_top.py` is open.
#[test]
fn test_open_subclass_of_a_subclass_after_an_edit_of_its_base_class() {
    let (_temp, root) = write_chain();
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let top = root.join("ext/e/tests/test_top.py");
    open_file(&mut session, &top);
    let start = hover_and_definition(&mut session, &top);
    assert!(start[0].0.contains("partner_b: res.partner") && start[1].0.contains("third: res.partner"), "at start: {start:?}");
    edit_common(&mut session, &root, |session, step| assert_eq!(hover_and_definition(session, &top), start, "{step}"));
}

/// A test class of the workspace that inherits the edited class keeps its hover and its diagnostics.
#[test]
fn test_subclass_of_the_workspace_after_an_edit_of_its_base_class() {
    let (_temp, root) = write_chain();
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let ws = root.join("ws/g/tests/test_ws.py");
    open_file(&mut session, &ws);
    let start = (hover_and_definition(&mut session, &ws), codes(&session, &ws));
    assert!(start.0[1].0.contains("mine: res.partner") && !start.1.is_empty(), "at start: {start:?}");
    edit_common(&mut session, &root, |session, step| assert_eq!((hover_and_definition(session, &ws), codes(session, &ws)), start, "{step}"));
}

/// A test class out of the workspace that its package does not import (its own entry), open in the editor, keeps what
/// its base class assigns when the file of the base class is edited.
#[test]
fn test_open_subclass_its_package_does_not_import_after_an_edit_of_its_base_class() {
    let (_temp, root) = write_chain();
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let loose = root.join("ext/e/tests/test_loose.py");
    open_file(&mut session, &loose);
    let start = hover_and_definition(&mut session, &loose);
    assert!(start[0].0.contains("partner_b: res.partner"), "at start: {start:?}");
    // the hover of `loose` is left out: it is `Any` when the file is first opened, a partner after the edit
    let kept = |found: &[(String, Vec<String>)]| (found[0].clone(), found[1].1.clone());
    edit_common(&mut session, &root, |session, step| assert_eq!(kept(&hover_and_definition(session, &loose)), kept(&start), "{step}"));
}

/// The hover and the definitions of a name at each position of `positions` in the file `path`, open in the editor.
fn hover_and_definition_at(session: &mut SessionInfo, path: &Path, positions: &[(u32, u32)]) -> Vec<(String, Vec<String>)> {
    let path = path.sanitize();
    let file_info = session.file_mgr().get_file_info(&path).expect("the file is read");
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).expect("the file is loaded");
    positions.iter().map(|&(line, character)| {
        let hover = crate::common::get_hover_markdown(session, file_symbol, file_info, line, character).unwrap_or_default();
        let definitions = crate::common::get_definition_locs(session, file_symbol, file_info, line, character).into_iter()
            .map(|link| format!("{}:{:?}", link.target_uri.path(), link.target_selection_range)).collect();
        (hover, definitions)
    }).collect()
}

/// An open test class imports a file (`tools.py`) that imports a function and a constant of the edited file without
/// inheriting a class of it. The open test class keeps its hover and definitions, and so does `make` in
/// `test_tool.py`. `tools.py` is not evaluated again: after the edit, `helper` and `LIMIT` in it are `Any` and have no
/// definition (as at 1.9.0-rc56), so only their state at start is checked.
#[test]
fn test_import_of_a_function_of_the_edited_file_without_inheritance() {
    let (_temp, root) = write_chain();
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let tool = root.join("ext/e/tests/test_tool.py");
    let tools = root.join("ext/e/tests/tools.py");
    open_file(&mut session, &tool);
    open_file(&mut session, &tools);
    let found = |session: &mut SessionInfo| (
        hover_and_definition_at(session, &tool, &[(7, 27), (10, 14), (11, 16)]),
        hover_and_definition_at(session, &tools, &[(0, 21), (0, 29), (4, 11), (4, 24)]),
    );
    let start = found(&mut session);
    assert!(start.0[0].0.contains("partner_b: res.partner") && start.0[1].0.contains("other: res.partner"), "at start: {start:?}");
    assert!(start.0[2].0.contains("make") && start.1.iter().all(|(hover, definitions)| !hover.is_empty() && !definitions.is_empty()), "at start: {start:?}");
    assert!(start.1[2].0.contains("helper") && start.1[3].0.contains("LIMIT"), "at start: {start:?}");
    edit_common(&mut session, &root, |session, step| assert_eq!(found(session).0, start.0, "{step}"));
}
