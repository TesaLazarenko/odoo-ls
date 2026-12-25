//! The fields a file adds to a class of another file with `setattr` and `__set_name__` (`core/runtime_fields.rs`): the reports of all that
//! uses the model follow the edits of that file, which declares no model itself.

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_types::{DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidOpenTextDocumentParams, FileChangeType, FileEvent, NumberOrString, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::constants::DiagnosticSource;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

/// The code, then the lines it is reported on without the added field.
type Reports = &'static [(u32, &'static str)];

const DEMO: &str = "from odoo import api, models


class Demo(models.Model):
    _name = 'sa.demo'
    _description = 'Demo'
    _rec_name = 'title'
    _order = 'title'

    @api.constrains('title')
    def _check_title(self):
        self.create({'title': 1})
        self.search([('title', '=', 1)])
";
const DEMO_REPORTS: Reports = &[(7, "OLS03014"), (8, "OLS03014"), (10, "OLS03014"), (12, "OLS03014"), (13, "OLS03011")];
const HEIR: &str = "from odoo import models


class Heir(models.Model):
    _name = 'sa.heir'
    _inherit = 'sa.demo'
    _description = 'Heir'
    _order = 'title'
";
const HEIR_REPORTS: Reports = &[(8, "OLS03014")];
/// Inherits `sa.demo` through `sa.heir`.
const GRAND: &str = "from odoo import api, fields, models


class Grand(models.Model):
    _name = 'sa.grand'
    _inherits = {'sa.heir': 'heir_id'}
    _description = 'Grand'
    _rec_name = 'title'

    heir_id = fields.Many2one('sa.heir', required=True, ondelete='cascade')

    @api.constrains('title')
    def _check_title(self):
        pass
";
const GRAND_REPORTS: Reports = &[(8, "OLS03014"), (12, "OLS03014")];
const USE: &str = "from odoo import api, fields, models


class Use(models.Model):
    _name = 'sa.use'
    _description = 'Use'

    demo_id = fields.Many2one('sa.demo')
    demo_title = fields.Char(related='demo_id.title')

    @api.depends('demo_id.title')
    def use(self):
        self.env['sa.demo'].search([('title', '=', 1)])
        self.env['sa.grand'].search([('title', '=', 1)])
        self.search([('title', '=', 1)])
";
const USE_REPORTS: Reports = &[(9, "OLS03014"), (11, "OLS03014"), (13, "OLS03011"), (14, "OLS03011"), (15, "OLS03011")];
/// What `use.py` reports in any case: a model with no link to `sa.demo` but a field.
const USE_ALWAYS: Reports = &[(15, "OLS03011")];
const XML: &str = "<odoo>
    <record id=\"demo\" model=\"sa.demo\">
        <field name=\"title\">a</field>
    </record>
    <record id=\"use\" model=\"sa.use\">
        <field name=\"title\">a</field>
    </record>
</odoo>
";
const XML_REPORTS: Reports = &[(3, "OLS05057"), (6, "OLS05057")];
const XML_ALWAYS: Reports = &[(6, "OLS05057")];
const CSV: &str = "id,title\ndemo_csv,a\n";
const CSV_REPORTS: Reports = &[(1, "OLS05057")];

const IMPORT: &str = "from odoo import fields\nfrom .demo import Demo\n\n";
const ANY_NAME: &str = "for name in ('title', 'code'):
    field = fields.Char()
    setattr(Demo, name, field)
    field.__set_name__(Demo, name)
";
/// A function that adds a field to the class it is given.
const FUNCTION: &str = "from odoo import fields


def add_field(cls, name):
    field = fields.Char()
    setattr(cls, name, field)
    field.__set_name__(cls, name)
";
const SETATTR: &str = "    setattr(cls, name, field)\n";
const SET_NAME: &str = "    field.__set_name__(cls, name)\n";

/// `add.py` with `code`.
fn add(code: &str) -> String {
    format!("{IMPORT}{code}")
}

/// Runs `test` with the modules loaded, and `code` in `add.py`. `ext/sa_e` is out of the workspace.
fn with_modules(code: &str, external: &str, test: impl FnOnce(&mut SessionInfo, &Path)) {
    with_files(&[("ws/sa_m/add.py", &add(code)), ("ext/sa_e/external.py", external)], test);
}

/// Runs `test` with the modules loaded, `files` added to theirs or in their place.
fn with_files(files: &[(&str, &str)], test: impl FnOnce(&mut SessionInfo, &Path)) {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for (file, content) in [
        ("ws/sa_m/__manifest__.py", S!("{'name': 'sa_m', 'depends': ['base'], 'data': ['data/demo.xml', 'data/sa.demo.csv']}\n")),
        ("ws/sa_m/__init__.py", S!("from . import demo, add, add_too, heir, grand, use\n")),
        ("ws/sa_m/demo.py", S!(DEMO)),
        ("ws/sa_m/add.py", add("")),
        ("ws/sa_m/add_too.py", S!("")),
        ("ws/sa_m/heir.py", S!(HEIR)),
        ("ws/sa_m/grand.py", S!(GRAND)),
        ("ws/sa_m/use.py", S!(USE)),
        ("ws/sa_m/data/demo.xml", S!(XML)),
        ("ws/sa_m/data/sa.demo.csv", S!(CSV)),
        ("ws/sa_n/__manifest__.py", S!("{'name': 'sa_n', 'depends': ['sa_m', 'sa_e']}\n")),
        ("ws/sa_n/__init__.py", S!("from . import far\n")),
        ("ws/sa_n/far.py", HEIR.replace("sa.heir", "sa.far")),
        ("ext/sa_e/__manifest__.py", S!("{'name': 'sa_e', 'depends': ['sa_m']}\n")),
        ("ext/sa_e/__init__.py", S!("from . import external\n")),
        ("ext/sa_e/external.py", S!("")),
        ("ext/sa_e/tools.py", S!(FUNCTION)),
    ].into_iter().chain(files.iter().map(|(file, content)| (*file, S!(*content)))) {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    test(&mut session, &root);
}

/// The reports of `file`: line and code.
fn codes(session: &SessionInfo, file: PathBuf) -> Vec<(u32, String)> {
    let info = session.file_mgr().get_file_info(&file.sanitize()).expect("the file is read");
    let mut codes: Vec<(u32, String)> = FileInfo::lsp_diagnostics(session, info).unwrap().1.into_iter().map(|d| match d.code {
        Some(NumberOrString::String(code)) => (d.range.start.line + 1, code),
        code => panic!("{code:?}"),
    }).collect();
    codes.sort();
    codes
}

/// The reports of all the files that use the model: those that do not see `title` when it is not `added`, else only
/// those of the model that has no such field.
fn check(session: &SessionInfo, root: &Path, added: bool, when: &str) {
    for (file, missing, always) in [
        ("sa_m/demo.py", DEMO_REPORTS, &[] as Reports),
        ("sa_m/heir.py", HEIR_REPORTS, &[]),
        ("sa_m/grand.py", GRAND_REPORTS, &[]),
        ("sa_m/use.py", USE_REPORTS, USE_ALWAYS),
        ("sa_n/far.py", HEIR_REPORTS, &[]),
        ("sa_m/data/demo.xml", XML_REPORTS, XML_ALWAYS),
        ("sa_m/data/sa.demo.csv", CSV_REPORTS, &[]),
    ] {
        let expected: Vec<(u32, String)> =
            if added { always } else { missing }.iter().map(|(line, code)| (*line, S!(*code))).collect();
        assert_eq!(codes(session, root.join("ws").join(file)), expected, "{file}, {when}");
    }
}

/// The editor changes `file` to `text`; it opens it first at the version 2.
fn edit(session: &mut SessionInfo, file: PathBuf, version: i32, text: &str) {
    let uri = FileMgr::pathname2uri(&file.sanitize());
    if version == 2 {
        Odoo::handle_did_open(session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: fs::read_to_string(&file).unwrap() },
        });
    }
    Odoo::handle_did_change(session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri, version },
        content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: S!(text) }],
    });
    assert_eq!(BuildScheduler::get_rebuild_queue_size(session), 0, "the rebuild ends");
}

/// The client tells that `file` changed on the disk.
fn watched(session: &mut SessionInfo, file: &Path, typ: FileChangeType) {
    Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&file.sanitize()), typ }] });
    BuildScheduler::process_rebuilds(session, false);
}

/// Each step is a new text of `add.py`: the field is there only while both calls are, for the same class, field and name.
#[test]
fn test_calls_are_edited_away_and_back() {
    let field = "field = fields.Char()\n";
    let (setattr, set_name) = ("setattr(Demo, 'title', field)\n", "field.__set_name__(Demo, 'title')\n");
    let both = format!("{field}{setattr}{set_name}");
    let steps = [
        (S!(""), false),
        (S!(ANY_NAME), true),
        (ANY_NAME.replace("    setattr(Demo, name, field)\n", ""), false),
        (both.clone(), true),
        (format!("{field}{setattr}"), false),
        (format!("{field}{set_name}{setattr}"), true),
        (format!("{field}{set_name}"), false),
        (both.clone(), true),
        (both.replace("fields.Char()", "print"), false),
        (both.replace("'title'", "'titel'"), false),
        (both.replacen("'title'", "'titel'", 1), false),
        (both.replace("Demo", "fields.Char"), false),
        (format!("{}add_field(Demo, 'title')\n", FUNCTION.replace("from odoo import fields\n", "")), true),
        (FUNCTION.replace("from odoo import fields\n", ""), false),
        (format!("def add_field():\n    {}\n\nadd_field()\n", both.trim_end().replace('\n', "\n    ")), true),
        (format!("def add_field():\n    {}\n", both.trim_end().replace('\n', "\n    ")), false),
    ];
    with_modules(ANY_NAME, "", |session, root| {
        check(session, root, true, "at start");
        for (version, (code, added)) in (2..).zip(&steps) {
            edit(session, root.join("ws/sa_m/add.py"), version, &add(code));
            check(session, root, *added, code);
        }
    });
    // a fresh start with the same text has the same reports
    for (code, added) in [&steps[2], &steps[3], &steps[4], &steps[6]] {
        with_modules(code, "", |session, root| check(session, root, *added, &format!("at start: {code}")));
    }
}

/// The calls are of a pair only in one file: `setattr` here and `__set_name__` there change nothing, in any order.
#[test]
fn test_calls_of_two_files() {
    let field = "from odoo import fields\n\nfield = fields.Char()\n";
    let (setattr, set_name) = ("setattr(Demo, 'title', field)\n", "field.__set_name__(Demo, 'title')\n");
    let own = format!("from .add_too import field\n\n{setattr}");
    with_files(&[("ws/sa_m/add_too.py", field), ("ws/sa_m/add.py", &add(&own))], |session, root| {
        check(session, root, false, "at start");
        edit(session, root.join("ws/sa_m/add_too.py"), 2, &format!("{field}from .demo import Demo\n{set_name}"));
        check(session, root, false, "each call in its file");
        edit(session, root.join("ws/sa_m/add.py"), 2, &add(&format!("{own}{set_name}")));
        check(session, root, true, "both in one");
    });
}

/// The class gets a new symbol, the file with the `setattr` is as it was: in the workspace, and out of it, where a file
/// is not evaluated again.
#[test]
fn test_file_of_the_class_is_edited() {
    let external = format!("from odoo import fields\nfrom odoo.addons.sa_m.demo import Demo\n\n{ANY_NAME}");
    for (code, external) in [(ANY_NAME, ""), ("", external.as_str())] {
        with_modules(code, external, |session, root| {
            check(session, root, true, "at start");
            for version in 2..4 {
                edit(session, root.join("ws/sa_m/demo.py"), version, &format!("{DEMO}{}", "\n".repeat(version as usize)));
                check(session, root, true, "after an edit of the class");
            }
        });
    }
}

/// Two files add the field: it goes away with the last one.
#[test]
fn test_files_are_deleted_and_created() {
    with_modules(ANY_NAME, "", |session, root| {
        let (first, second) = (root.join("ws/sa_m/add.py"), root.join("ws/sa_m/add_too.py"));
        fs::write(&second, add(ANY_NAME)).unwrap();
        watched(session, &second, FileChangeType::CHANGED);
        check(session, root, true, "two files");
        fs::remove_file(&second).unwrap();
        watched(session, &second, FileChangeType::DELETED);
        check(session, root, true, "one is deleted");
        fs::remove_file(&first).unwrap();
        watched(session, &first, FileChangeType::DELETED);
        check(session, root, false, "both are deleted");
        fs::write(&first, add(ANY_NAME)).unwrap();
        watched(session, &first, FileChangeType::CREATED);
        check(session, root, true, "one is created again");
    });
}

/// An edit that leaves the added fields as they were: the files that use the model are not validated again.
#[test]
fn test_edit_that_changes_no_field() {
    with_modules(ANY_NAME, "", |session, root| {
        let (add_file, xml) = (root.join("ws/sa_m/add.py"), root.join("ws/sa_m/data/demo.xml"));
        // the reports of the validation come back only if the file is validated again
        let info = session.file_mgr().get_file_info(&xml.sanitize()).expect("the file is read");
        session.file_mgr_mut()[info].replace_diagnostics(DiagnosticSource::XML_VALIDATION, vec![]);
        edit(session, add_file.clone(), 2, &add(&format!("OTHER = 1\n{ANY_NAME}")));
        assert_eq!(codes(session, xml), vec![], "not validated again");
        edit(session, add_file, 3, &add(""));
        check(session, root, false, "validated again");
    });
}

/// The function that adds the field is in another file than the call that gives it the class.
#[test]
fn test_function_of_another_file() {
    let external = "from odoo.addons.sa_m.demo import Demo\nfrom . import tools\n\ntools.add_field(Demo, 'title')\n";
    with_modules("", external, |session, root| check(session, root, true, "out of the workspace"));
    let without = |call: &str| FUNCTION.replace(call, "");
    for call in ["from .add_too import add_field\n\nadd_field(Demo, 'title')\n", "from . import add_too\n\nadd_too.add_field(Demo, 'title')\n"] {
        // the file with the call is read first, or that with the function
        for order in ["demo, add, add_too", "add_too, demo, add", "demo, add"] {
            let init = format!("from . import {order}, heir, grand, use\n");
            with_files(&[("ws/sa_m/__init__.py", &init), ("ws/sa_m/add_too.py", FUNCTION), ("ws/sa_m/add.py", &add(call))], |session, root| {
                check(session, root, true, order);
                let function = root.join("ws/sa_m/add_too.py");
                let steps = [(without(SET_NAME), false), (S!(FUNCTION), true), (without(SETATTR), false), (S!(FUNCTION), true)];
                for (version, (text, added)) in (2..).zip(steps) {
                    edit(session, function.clone(), version, &text);
                    check(session, root, added, &format!("{call}, {order}, version {version}"));
                }
                edit(session, root.join("ws/sa_m/add.py"), 2, &add(&call.replace("'title'", "'titel'")));
                check(session, root, false, "another name");
            });
            with_files(&[("ws/sa_m/__init__.py", &init), ("ws/sa_m/add_too.py", &without(SET_NAME)), ("ws/sa_m/add.py", &add(call))], |session, root| {
                check(session, root, false, order);
                edit(session, root.join("ws/sa_m/add_too.py"), 2, FUNCTION);
                check(session, root, true, &format!("{call}, {order}, the function adds it later"));
            });
        }
    }
}

/// The function is imported from a package that has it from another file.
#[test]
fn test_function_given_by_another_file() {
    let init = "from . import demo, add, heir, grand, use\n";
    for code in ["from .tools import add_field\n\nadd_field(Demo, 'title')\n", "from . import tools\n\ntools.add_field(Demo, 'title')\n"] {
        with_files(&[
            ("ws/sa_m/__init__.py", init), ("ws/sa_m/add.py", &add(code)),
            ("ws/sa_m/tools/__init__.py", "from .inner import add_field\n"), ("ws/sa_m/tools/inner.py", FUNCTION),
        ], |session, root| {
            check(session, root, true, code);
            let inner = root.join("ws/sa_m/tools/inner.py");
            // the file goes away, and comes back; not open yet, else the text of the editor stays
            fs::remove_file(&inner).unwrap();
            watched(session, &inner, FileChangeType::DELETED);
            check(session, root, false, &format!("{code}, the file is deleted"));
            fs::write(&inner, FUNCTION).unwrap();
            watched(session, &inner, FileChangeType::CREATED);
            check(session, root, true, &format!("{code}, the file is there again"));
            for (version, added) in [(2, false), (3, true), (4, false), (5, true)] {
                let text = if added { S!(FUNCTION) } else { FUNCTION.replace(SET_NAME, "") };
                edit(session, inner.clone(), version, &text);
                check(session, root, added, &format!("{code}, version {version}"));
            }
        });
    }
}

/// The class is imported from a package that has it from its own file: that one is edited, the file with the calls is
/// not evaluated again.
#[test]
fn test_class_given_by_another_file() {
    let call = format!("from odoo import fields\nfrom .given import Demo\n\n{ANY_NAME}");
    with_files(&[
        ("ws/sa_m/__init__.py", "from . import demo, given, add, heir, grand, use\n"),
        ("ws/sa_m/given.py", "from .demo import Demo\n"), ("ws/sa_m/add.py", &call),
    ], |session, root| {
        check(session, root, true, "at start");
        let demo = root.join("ws/sa_m/demo.py");
        edit(session, demo.clone(), 2, &format!("{DEMO}\n"));
        check(session, root, true, "the class is edited");
        // the class that has the field is of another model
        let other = "\n\nclass Demo(models.Model):\n    _name = 'sa.other'\n    _description = 'Other'\n";
        edit(session, demo.clone(), 3, &format!("{}{other}", DEMO.replace("class Demo", "class First")));
        check(session, root, false, "the class is another one");
        edit(session, demo, 4, DEMO);
        check(session, root, true, "the class is the first one again");
    });
}
