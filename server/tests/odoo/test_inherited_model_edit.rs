//! A file that uses a model reports again when a model that this one inherits changes, at any depth of `_inherit` and
//! `_inherits`: after each edit the reports of all files are those of a server started on the edited text.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_server::Message;
use lsp_types::notification::{Notification, PublishDiagnostics};
use lsp_types::{Diagnostic, PublishDiagnosticsParams, DidCloseTextDocumentParams, DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidOpenTextDocumentParams, FileChangeType, FileEvent, NumberOrString, TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::constants::{BuildSteps, DiagnosticSource};
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::core::symbols::SymbolTable;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

type Files = BTreeMap<&'static str, String>;
type Reports = BTreeMap<&'static str, Vec<(u32, String)>>;

const FIELD: &str = "    late = fields.Integer()\n";
const RENAMED: &str = "    later = fields.Integer()\n";
const METHOD: &str = "    def _late_compute(self): ...\n";
const ORDER: &str = "    _order = 'late'\n";

/// The files that report without the field `late` of `z.root`, that they have only through other models,
const HEIRS: [&str; 20] = [
    "ws/z_a/deep.py", "ws/z_a/deleg.py", "ws/z_a/diamond.py", "ws/z_a/heir_own.py", "ws/z_a/leaf.py", "ws/z_a/leaf.xml",
    "ws/z_a/loop_b.py", "ws/z_a/more_leaf.py", "ws/z_a/more_mid.py", "ws/z_a/own_leaf.py", "ws/z_a/path_leaf.py",
    "ws/z_a/path_leaf_mapped.py", "ws/z_a/path_leaf_search.py", "ws/z_a/related.py", "ws/z_a/use_deep.py", "ws/z_a/use_heir_own.py", "ws/z_a/use_leaf.py", "ws/z_a/z.leaf.csv", "ws/z_c/far.py", "ws/z_c/use_far.py",
];
/// and those whose model names `z.root` itself, or that come to it by a path of fields.
const CHILDREN: [&str; 5] = ["ws/z_a/loop_a.py", "ws/z_a/mid.py", "ws/z_a/own.py", "ws/z_a/path_root.py", "ws/z_a/path_root_search.py"];

/// A file with a class that has `head` (`_name`, `_inherit`..) and `body`.
fn class(head: &str, body: &str) -> String {
    let head: String = head.split("; ").map(|line| format!("    {line}\n")).collect();
    let import = if body.contains("fields.") { "fields, models" } else { "models" };
    format!("from odoo import {import}\n\n\nclass Model(models.Model):\n{head}\n{body}")
}

/// A model that uses the field of `model`, that it has no other link to.
fn user(name: &str, model: &str) -> String {
    class(&format!("_name = '{name}'"), &format!("    def use(self):
        self.env['{model}'].search([('late', '=', 1)])
        self.env['{model}'].create({{'late': 1}})
"))
}

/// A model with fields that take their value at the end of the path `holder_id.{field}`.
fn path(name: &str, field: &str) -> String {
    class(&format!("_name = '{name}'"), &format!("    holder_id = fields.Many2one('z.holder')
    copy = fields.Integer(related='holder_id.{field}.late')
    total = fields.Integer(compute='_compute_total')

    @api.depends('holder_id.{field}.late')
    def _compute_total(self): ...
")).replace("import fields", "import api, fields")
}

/// A model that searches another one by the path `{field}.late`.
fn path_search(name: &str, field: &str) -> String {
    class(&format!("_name = '{name}'"), &format!("    def use(self):\n        self.env['z.holder'].search([('{field}.late', '=', 1)])\n"))
}

fn record(model: &str) -> String {
    format!("<odoo>\n    <record id=\"a_record\" model=\"{model}\">\n        <field name=\"late\">1</field>\n    </record>\n</odoo>\n")
}

/// `z_a` declares `z.root` and what inherits it. `z_b` and `z_c` depend on it: `z_b` extends `z.root`, `z_c` depends on
/// it too and inherits `z.mid`, whose module does not see `z_b`. `ext/z_lib`, out of the workspace, declares models that
/// `z_a` extends and uses.
fn files() -> Files {
    files_with(&[])
}

/// `files()` with `more`: other files, that their module imports, and other texts of its files.
fn files_with(more: &[(&'static str, String)]) -> Files {
    let modules = [
        ("z_a", "'z_lib'", "'leaf.xml', 'z.leaf.csv'"),
        ("z_b", "'z_a'", ""),
        ("z_c", "'z_a', 'z_b'", ""),
        ("z_lib", "'base'", ""),
    ];
    let mut files: Files = [
        ("ws/z_a/a_names.py", S!("PARENT = 'z.root'\n")),
        ("ws/z_a/root.py", class("_name = 'z.root'", "")),
        ("ws/z_a/more_root.py", class("_inherit = 'z.root'", "")),
        ("ws/z_a/mid.py", class("_name = 'z.mid'; _inherit = 'z.root'", ORDER)),
        ("ws/z_a/mid_b.py", class("_name = 'z.mid.b'; _inherit = 'z.root'", "")),
        ("ws/z_a/more_mid.py", class("_inherit = 'z.mid'", ORDER)),
        ("ws/z_a/leaf.py", class("_name = 'z.leaf'; _inherit = 'z.mid'", &format!("{ORDER}    total = fields.Integer(compute='_late_compute')\n"))),
        ("ws/z_a/more_leaf.py", class("_inherit = 'z.leaf'", ORDER)),
        ("ws/z_a/deep.py", class("_name = 'z.deep'; _inherit = ['z.leaf']", ORDER)),
        ("ws/z_a/diamond.py", class("_name = 'z.diamond'; _inherit = ['z.mid', 'z.mid.b']", ORDER)),
        // the two inherit each other
        ("ws/z_a/loop_a.py", class("_name = 'z.loop.a'; _inherit = ['z.loop.b', 'z.root']", ORDER)),
        ("ws/z_a/loop_b.py", class("_name = 'z.loop.b'; _inherit = ['z.loop.a']", ORDER)),
        ("ws/z_a/own.py", class("_name = 'z.own'; _inherits = {'z.root': 'root_id'}",
            &format!("{ORDER}    root_id = fields.Many2one('z.root', required=True)\n"))),
        ("ws/z_a/own_leaf.py", class("_name = 'z.own.leaf'; _inherits = {'z.leaf': 'leaf_id'}",
            &format!("{ORDER}    leaf_id = fields.Many2one('z.leaf', required=True)\n    total = fields.Integer(compute='_late_compute')\n"))),
        ("ws/z_a/heir_own.py", class("_name = 'z.heir.own'; _inherit = 'z.own'", ORDER)),
        ("ws/z_a/deleg.py", class("_name = 'z.deleg'", &format!("{ORDER}    leaf_id = fields.Many2one('z.leaf', delegate=True, required=True)\n"))),
        ("ws/z_a/related.py", class("_name = 'z.related'",
            "    leaf_id = fields.Many2one('z.leaf')\n    copy = fields.Integer(related='leaf_id.late')\n")),
        // the models at the end of a path of fields are named by the file of `z.holder` only
        ("ws/z_a/holder.py", class("_name = 'z.holder'", "    leaf_id = fields.Many2one('z.leaf')\n    root_id = fields.Many2one('z.root')\n")),
        ("ws/z_a/path_leaf.py", path("z.path.leaf", "leaf_id")),
        ("ws/z_a/path_leaf_mapped.py", class("_name = 'z.path.leaf.mapped'",
            "    def use(self):\n        self.env['z.holder'].search([]).mapped('leaf_id.late')\n")),
        ("ws/z_a/path_leaf_search.py", path_search("z.path.leaf.search", "leaf_id")),
        ("ws/z_a/path_root.py", path("z.path.root", "root_id")),
        ("ws/z_a/path_root_search.py", path_search("z.path.root.search", "root_id")),
        ("ws/z_a/use_leaf.py", user("z.use.leaf", "z.leaf")),
        ("ws/z_a/use_deep.py", user("z.use.deep", "z.deep")),
        ("ws/z_a/use_heir_own.py", user("z.use.heir.own", "z.heir.own")),
        ("ws/z_a/other.py", class("_name = 'z.other'", ORDER)),
        ("ws/z_a/more_base.py", class("_inherit = 'base'", "")),
        ("ws/z_a/more_lib_root.py", class("_inherit = 'z.lib.root'", "")),
        ("ws/z_a/use_lib_mid.py", user("z.use.lib.mid", "z.lib.mid")),
        ("ws/z_a/lib_leaf.py", class("_name = 'z.lib.leaf'; _inherit = 'z.lib.mid'", ORDER)),
        ("ws/z_a/use_lib_holder.py", user("z.use.lib.holder", "z.lib.holder").replace("'].", "'].mid_id.")),
        ("ws/z_a/leaf.xml", record("z.leaf")),
        ("ws/z_a/z.leaf.csv", S!("id,late\none,1\n")),
        ("ws/z_b/far_root.py", class("_inherit = 'z.root'", "")),
        ("ws/z_c/far.py", class("_name = 'z.far'; _inherit = 'z.mid'", ORDER)),
        ("ws/z_c/use_far.py", user("z.use.far", "z.far")),
        ("ext/z_lib/lib_root.py", class("_name = 'z.lib.root'", "")),
        ("ext/z_lib/lib_holder.py", class("_name = 'z.lib.holder'", "    mid_id = fields.Many2one('z.lib.mid')\n")),
        ("ext/z_lib/lib_mid.py", class("_name = 'z.lib.mid'; _inherit = 'z.lib.root'", "")),
    ].into_iter().collect();
    files.extend(more.iter().cloned());
    for (module, depends, data) in modules {
        let names: Vec<&str> = files.keys().filter_map(|file| file.split_once(&format!("/{module}/"))?.1.strip_suffix(".py")).collect();
        let init = format!("from . import {}\n", names.join(", "));
        let folder = if module == "z_lib" { "ext" } else { "ws" };
        files.insert(format!("{folder}/{module}/__init__.py").leak(), init);
        files.insert(format!("{folder}/{module}/__manifest__.py").leak(), format!("{{'name': '{module}', 'depends': [{depends}], 'data': [{data}]}}\n"));
    }
    files
}

/// Runs `test` with a server started on `files`.
fn with_files<R>(files: &Files, test: impl FnOnce(&mut SessionInfo, &Path) -> R) -> R {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    for (file, content) in files {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    test(&mut session, &root)
}

/// The reports of `files`: line and code. Only the files that have some.
fn reports(session: &SessionInfo, root: &Path, files: &Files) -> Reports {
    files.keys().filter_map(|&file| {
        let info = session.file_mgr().get_file_info(&root.join(file).sanitize())?;
        let codes = codes(FileInfo::lsp_diagnostics(session, info)?.1);
        (!codes.is_empty()).then_some((file, codes))
    }).collect()
}

fn codes(diagnostics: Vec<Diagnostic>) -> Vec<(u32, String)> {
    let mut codes: Vec<(u32, String)> = diagnostics.into_iter().map(|d| match d.code {
        Some(NumberOrString::String(code)) => (d.range.start.line + 1, code),
        code => panic!("{code:?}"),
    }).collect();
    codes.sort();
    codes
}

/// Every publication for `file` since the last call, in order.
fn published(session: &SessionInfo, file: &Path) -> Vec<Vec<(u32, String)>> {
    let uri = FileMgr::pathname2uri(&file.sanitize());
    std::iter::from_fn(|| session._consume_message()).filter_map(|message| match message {
        Message::Notification(n) if n.method == PublishDiagnostics::METHOD => {
            let params: PublishDiagnosticsParams = serde_json::from_value(n.params).unwrap();
            (params.uri == uri).then(|| codes(params.diagnostics))
        }
        _ => None,
    }).collect()
}

/// The files whose reports differ.
fn differing(a: &Reports, b: &Reports, files: &Files) -> Vec<&'static str> {
    files.keys().copied().filter(|file| a.get(file) != b.get(file)).collect()
}

/// The editor changes `file` to `text`, it opens it first if it is not open.
fn edit(session: &mut SessionInfo, file: PathBuf, version: i32, text: &str) {
    let uri = FileMgr::pathname2uri(&file.sanitize());
    if !session.sync_odoo.opened_files.contains(&file.sanitize()) {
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

/// Starts a server on the files changed by `start`, then changes a file at each of `steps`. After each, the reports of
/// all files are those of a server started on the same text, and they changed in the files named by the step, no other.
fn check(start: &[(&'static str, String)], steps: &[(&'static str, String, Vec<&str>)]) {
    let mut now = files_with(start);
    let mut before = with_files(&now, |session, root| reports(session, root, &now));
    with_files(&now.clone(), |session, root| {
        for (n, (file, text, changed)) in steps.iter().enumerate() {
            now.insert(file, text.clone());
            edit(session, root.join(file), n as i32 + 2, text);
            let live = reports(session, root, &now);
            let fresh = with_files(&now, |session, root| reports(session, root, &now));
            let stale: Vec<_> = differing(&live, &fresh, &now).into_iter().map(|file| (file, live.get(file), fresh.get(file))).collect();
            assert!(stale.is_empty(), "step {n}, {file}: stale (after the edit, after a start): {stale:#?}");
            let mut changed = changed.clone();
            changed.sort();
            assert_eq!(differing(&before, &fresh, &now), changed, "step {n}, {file}: the files whose reports change");
            before = fresh;
        }
    });
}

/// `HEIRS` and `CHILDREN`: all that report without the field.
fn all() -> Vec<&'static str> {
    HEIRS.into_iter().chain(CHILDREN).collect()
}

fn root_with(members: &str) -> String {
    class("_inherit = 'z.root'", members)
}

#[test]
fn test_field_of_an_extension() {
    let more = "ws/z_a/more_root.py";
    check(&[], &[
        (more, root_with(FIELD), all()),
        (more, root_with(RENAMED), all()),
        (more, root_with(FIELD), all()),
        (more, root_with(""), all()),
    ]);
}

#[test]
fn test_field_of_the_declaration() {
    let root = "ws/z_a/root.py";
    check(&[(root, class("_name = 'z.root'", FIELD))], &[
        (root, class("_name = 'z.root'", ""), all()),
        (root, class("_name = 'z.root'", FIELD), all()),
    ]);
}

/// The methods come by `_inherit`, not by `_inherits`: `own_leaf.py` keeps its report.
#[test]
fn test_method_of_an_extension() {
    let more = "ws/z_a/more_root.py";
    check(&[], &[
        (more, root_with(METHOD), vec!["ws/z_a/leaf.py"]),
        (more, root_with(""), vec!["ws/z_a/leaf.py"]),
    ]);
}

/// The field stays, its type does not: the one of the fields related to it is another.
#[test]
fn test_type_of_a_field() {
    let more = "ws/z_a/more_root.py";
    let changed = vec!["ws/z_a/path_leaf.py", "ws/z_a/path_root.py", "ws/z_a/related.py"];
    check(&[(more, root_with(FIELD))], &[
        (more, root_with("    late = fields.Char()\n"), changed.clone()),
        (more, root_with(FIELD), changed),
    ]);
}

/// The model in the middle does not inherit `z.root` anymore, then it does again. An extension of `z.root` extends
/// another model.
#[test]
fn test_inheritance_changes() {
    let (mid, more) = ("ws/z_a/mid.py", "ws/z_a/more_root.py");
    let below_mid: Vec<&str> = all().into_iter().filter(|file| {
        !["ws/z_a/diamond.py", "ws/z_a/heir_own.py", "ws/z_a/loop_a.py", "ws/z_a/loop_b.py", "ws/z_a/own.py", "ws/z_a/path_root.py", "ws/z_a/path_root_search.py",
            "ws/z_a/use_heir_own.py"].contains(file)
    }).collect();
    let with_other = [all(), vec!["ws/z_a/other.py"]].concat();
    check(&[(more, root_with(FIELD))], &[
        (mid, class("_name = 'z.mid'", ORDER), below_mid.clone()),
        (mid, class("_name = 'z.mid'; _inherit = 'z.root'", ORDER), below_mid),
        (more, class("_inherit = 'z.other'", FIELD), with_other.clone()),
        (more, root_with(FIELD), with_other),
    ]);
}

/// The model in the middle gets another name, then its own again: the models that inherit it have nothing in between.
#[test]
fn test_model_in_the_middle_goes_and_comes_back() {
    let mid = "ws/z_a/mid.py";
    let below = vec!["ws/z_a/deleg.py", "ws/z_a/diamond.py", "ws/z_a/leaf.py", "ws/z_a/leaf.xml", "ws/z_a/more_mid.py", "ws/z_a/own_leaf.py",
        "ws/z_a/path_leaf.py", "ws/z_a/path_leaf_mapped.py", "ws/z_a/path_leaf_search.py", "ws/z_a/related.py", "ws/z_a/use_deep.py", "ws/z_a/use_leaf.py", "ws/z_a/z.leaf.csv", "ws/z_c/far.py", "ws/z_c/use_far.py"];
    check(&[("ws/z_a/more_root.py", root_with(FIELD))], &[
        (mid, class("_name = 'z.gone'; _inherit = 'z.root'", ORDER), below.clone()),
        (mid, class("_name = 'z.mid'; _inherit = 'z.root'", ORDER), below),
    ]);
}

/// The name of the inherited model is a constant of another file: the file of the model is evaluated again, not read again.
#[test]
fn test_inheritance_named_in_another_file() {
    let (names, mid) = ("ws/z_a/a_names.py", "ws/z_a/mid.py");
    let below_mid = vec!["ws/z_a/deep.py", "ws/z_a/deleg.py", "ws/z_a/leaf.py", "ws/z_a/leaf.xml", "ws/z_a/mid.py", "ws/z_a/more_leaf.py",
        "ws/z_a/more_mid.py", "ws/z_a/own_leaf.py", "ws/z_a/path_leaf.py", "ws/z_a/path_leaf_mapped.py", "ws/z_a/path_leaf_search.py", "ws/z_a/related.py", "ws/z_a/use_deep.py", "ws/z_a/use_leaf.py", "ws/z_a/z.leaf.csv",
        "ws/z_c/far.py", "ws/z_c/use_far.py"];
    let named = class("_name = 'z.mid'; _inherit = PARENT", ORDER).replace("models\n", "models\nfrom .a_names import PARENT\n");
    check(&[("ws/z_a/more_root.py", root_with(FIELD)), (mid, named)], &[(names, S!("PARENT = 'z.other'\n"), below_mid)]);
}

/// The extension names its model by a constant of another file: with another one, `z.root` loses the field, and so do those
/// that inherit it.
#[test]
fn test_extension_named_in_another_file() {
    let names = "ws/z_a/a_names.py";
    let named = root_with(FIELD).replace("'z.root'", "PARENT").replace("models\n", "models\nfrom .a_names import PARENT\n");
    let changed = [all(), vec!["ws/z_a/other.py"]].concat();
    check(&[("ws/z_a/more_root.py", named)], &[
        (names, S!("PARENT = 'z.other'\n"), changed.clone()),
        (names, S!("PARENT = 'z.root'\n"), changed),
    ]);
}

/// The extension names in another file what it adds to the model: the members that come are not those of its class. The
/// reader comes to the model by a field.
#[test]
fn test_parents_of_an_extension_named_in_another_file() {
    let names = "ws/z_a/a_names.py";
    let mut start = vec![reader("lib_assign", "self.env['z.lib.holder'].mid_id.late = 'x'")];
    start.push(("ws/z_a/more_lib_root.py", class("_name = 'z.lib.root'; _inherit = PARENTS", "")
        .replace("models\n", "models\nfrom .a_names import PARENTS\n")));
    start.push(("ws/z_a/extra.py", class("_name = 'z.extra'", FIELD)));
    start.push((names, S!("PARENT = 'z.root'\nPARENTS = ['z.lib.root']\n")));
    let changed = vec!["ws/z_a/lib_assign.py", "ws/z_a/lib_leaf.py", "ws/z_a/use_lib_holder.py", "ws/z_a/use_lib_mid.py"];
    check(&start, &[
        (names, S!("PARENT = 'z.root'\nPARENTS = ['z.lib.root', 'z.extra']\n"), changed.clone()),
        (names, S!("PARENT = 'z.root'\nPARENTS = ['z.lib.root']\n"), changed),
    ]);
}

/// The extension has the field from a class of Python, of another file.
#[test]
fn test_field_of_a_python_base_of_an_extension() {
    let base = "ws/z_a/a_base.py";
    let mixin = |members: &str| format!("from odoo import fields\n\n\nclass Mixin:\n    x = 1\n{members}");
    let more = root_with("").replace("(models.Model)", "(Mixin, models.Model)").replace("models\n", "models\nfrom .a_base import Mixin\n");
    // `a_base.py` reports an unused import without the field. `leaf.xml` keeps its report, at a start too: Odoo refuses a field
    // in a class that is no model
    let changed: Vec<&str> = all().into_iter().filter(|file| *file != "ws/z_a/leaf.xml").chain([base]).collect();
    check(&[(base, mixin("")), ("ws/z_a/more_root.py", more)], &[
        (base, mixin(FIELD), changed.clone()),
        (base, mixin(""), changed),
    ]);
}

/// The extension has the method from the base of its base, each of another file.
#[test]
fn test_method_of_a_python_base_of_a_base() {
    let far = "ws/z_a/a_far_base.py";
    let base = |members: &str| format!("class Far:\n    x = 1\n{members}");
    let start = [
        (far, base("")),
        ("ws/z_a/a_base.py", S!("from .a_far_base import Far\n\n\nclass Mixin(Far):\n    y = 1\n")),
        ("ws/z_a/more_root.py", root_with("").replace("(models.Model)", "(Mixin, models.Model)").replace("models\n", "models\nfrom .a_base import Mixin\n")),
    ];
    check(&start, &[
        (far, base(METHOD), vec!["ws/z_a/leaf.py"]),
        (far, base(""), vec!["ws/z_a/leaf.py"]),
        (far, base(METHOD), vec!["ws/z_a/leaf.py"]),
    ]);
}

/// What an extension gives to a model, and to those that inherit it: a field, records and a method.
const MEMBERS: &str = "    late = fields.Integer()
    other_id = fields.Many2one('z.other')

    def _late_other(self):
        return self.env['z.other']
";

/// The method `use` of `ws/z_a/{name}.py`, that names no model but that of `holder`.
fn reader(name: &str, body: &str) -> (&'static str, String) {
    let body: String = body.lines().map(|line| format!("        {line}\n")).collect();
    let members = format!("    number = fields.Integer()\n    leaf_id = fields.Many2one('z.leaf')\n\n    def use(self):\n{body}");
    (format!("ws/z_a/{name}.py").leak(), class(&format!("_name = 'z.{}'", name.replace('_', ".")), &members))
}

/// Methods that come to records by the field `field` of `holder`, and use there what `MEMBERS` gives. Each reports once
/// it is there, but for the two that tell otherwise.
fn readers(prefix: &str, holder: &str, field: &str) -> Vec<(&'static str, String)> {
    let holder = format!("self.env['{holder}']");
    let records = format!("{holder}.{field}");
    [
        ("assign", format!("{records}.late = 'x'")),
        ("assign_local", format!("records = {records}\nrecords.late = 'x'")),
        ("assign_loop", format!("for record in {records}:\n    record.late = 'x'")),
        ("assign_pair", format!("self.number, {records}.late = 1, 'x'")),
        ("value", format!("self.leaf_id = {records}.other_id")),
        ("second", format!("{records}.other_id.write({{'nope': 1}})")),
        ("second_local", format!("other = {records}.other_id\nother.write({{'nope': 1}})")),
        ("second_loop", format!("for other in {records}.other_id:\n    other.write({{'nope': 1}})")),
        ("second_pairs", format!("for index, other in enumerate({records}.other_id):\n    other.write({{'nope': 1}})")),
        ("second_comprehension", format!("return [other.write({{'nope': 1}}) for other in {records}.other_id]")),
        ("method", format!("{records}._late_other().write({{'nope': 1}})")),
        ("arity", format!("{records}._late_other(1)")),
        ("mapped", format!("others = {holder}.mapped('{field}.other_id')\nothers.write({{'nope': 1}})")),
        ("mapped_loop", format!("for other in {holder}.mapped('{field}.other_id'):\n    other.write({{'nope': 1}})")),
        // reports without it, that `alias_id` is not known, and something else with it
        ("alias", format!("{records}.alias_id.write({{'nope': 1}})")),
        // does not report, it is used by the method of the next file
        ("help", format!("return {records}.other_id")),
        ("help_use", format!("self.env['z.{prefix}.help'].use().write({{'nope': 1}})")),
    ].map(|(name, body)| reader(&format!("{prefix}_{name}"), &body)).to_vec()
}

/// The files of `readers` whose reports change with `MEMBERS`.
fn reporting(readers: &[(&'static str, String)]) -> Vec<&'static str> {
    readers.iter().map(|(file, _)| *file).collect()
}

/// What an extension gives to a model, and to those that inherit it: records of `model`.
fn records_of(model: &str) -> String {
    format!("    other_id = fields.Many2one('{model}')\n    other_ids = fields.Many2many('{model}')\n")
}

/// Functions that take a type from the records `X` when they are evaluated. Each reports if `z.other` has the records.
const FUNCTIONS: [&str; 15] = [
    "X.other_ids.filtered(lambda q: q.WRITE)",
    "X.other_ids.filtered(lambda q: q and q.WRITE)",
    "X.other_ids.sorted(key=lambda q: q.WRITE)",
    "X.other_ids.mapped(lambda q: q.WRITE)",
    "X.other_ids.grouped(lambda q: q.WRITE)",
    "sorted(X.other_ids, key=lambda q: q.WRITE)",
    "max(X.other_ids, key=lambda q: q.WRITE)",
    "list(filter(lambda q: q.WRITE, X.other_ids))",
    "list(map(lambda q: q.WRITE, X.other_ids))",
    "X.filtered(lambda r: r.other_ids.filtered(lambda q: q.WRITE))",
    "X.filtered(lambda r: (q := r.other_ids) and q.WRITE)",
    "[r.other_ids.filtered(lambda q: q.WRITE) for r in X]",
    "[q.WRITE for q in X.other_ids]",
    "any(q.WRITE for r in X for q in r.other_ids)",
    "X.filtered(lambda r: {q.id: q.WRITE for q in r.other_ids})",
];

/// Files with each of `FUNCTIONS`, on the model itself and on one that inherits it, by its name and by a field: in methods,
/// and in the values of a class body, of files that are evaluated before and after `more_root.py`.
fn files_with_functions() -> Vec<(&'static str, String)> {
    let mut files = vec![];
    for (name, records) in [("root", "self.env['z.root']"), ("leaf", "self.env['z.leaf']"), ("held", "self.env['z.holder'].leaf_id")] {
        let functions = FUNCTIONS.map(|function| function.replace('X', records).replace("WRITE", "write({'nope': 1})"));
        files.push(reader(&format!("in_method_{name}"), &functions.join("\n")));
        let values: String = functions.iter().enumerate().map(|(n, function)| match n % 3 {
            0 => format!("    a{n} = fields.Integer(default=lambda self: {function})\n"),
            1 => format!("    a{n}: int = fields.Integer(default=lambda self: {function})\n"),
            _ => format!("    fields.Integer(default=lambda self: {function})\n"),
        }).collect();
        for place in ["before", "z_after"] {
            files.push((format!("ws/z_a/{place}_{name}.py").leak(), class(&format!("_name = 'z.{place}.{name}'"), &values)));
        }
    }
    files
}

/// The parameters of the lambdas and the names bound in them follow the records they are given: those of another model, or
/// none that are known.
#[test]
fn test_types_given_to_functions() {
    let more = "ws/z_a/more_root.py";
    let functions = files_with_functions();
    let readers: Vec<&str> = functions.iter().map(|(file, _)| *file).collect();
    let mut start = functions;
    start.push(("ws/z_a/a_nope.py", class("_name = 'z.nope'", "    nope = fields.Integer()\n")));
    let (reported, fine) = (root_with(&records_of("z.other")), root_with(&records_of("z.nope")));
    check(&start, &[
        (more, reported.clone(), readers.clone()),
        // the field is missing
        (more, root_with(""), readers.clone()),
        (more, fine.clone(), readers.clone()),
        (more, reported.clone(), readers.clone()),
        (more, fine, readers.clone()),
    ]);
    start.push((more, reported.clone()));
    let renamed = reported.replace("other_i", "others_i");
    check(&start, &[(more, root_with(""), readers.clone()), (more, reported, readers.clone()), (more, renamed, readers.clone())]);
    // each of them says it
    let files = files_with(&start);
    let all = with_files(&files, |session, root| reports(session, root, &files));
    for file in readers {
        assert_eq!(all[file].iter().filter(|(_, code)| code == "OLS03014").count(), FUNCTIONS.len(), "{file}: {:?}", all[file]);
    }
}

/// `except (Error, Other) as e`: nothing is known of `e` any more once `Other` is no class.
#[test]
fn test_name_of_an_exception() {
    let (other, is_class) = ("ws/z_a/a_other.py", "class Other(Exception):\n    def run(self): ...\n");
    let (file, text) = reader("raises", "try:\n    pass\nexcept (Error, Other) as e:\n    e.run(1)");
    let start = [
        (file, text.replace("models\n", "models\nfrom .a_error import Error\nfrom .a_other import Other\n")),
        ("ws/z_a/a_error.py", is_class.replace("Other", "Error")),
        (other, S!(is_class)),
    ];
    check(&start, &[(other, S!("Other = (KeyError, ValueError)\n"), vec![file]), (other, S!(is_class), vec![file])]);
}

/// The class body is evaluated before the file of an extension that declares the field again, with another model: what was
/// known then is not kept.
#[test]
fn test_types_given_to_functions_before_an_extension() {
    let functions = "    a = fields.Integer(default=lambda self: self.env['z.leaf'].other_ids.filtered(lambda q: q.write({'nope': 1})))
    b = fields.Integer(default=lambda self: [q.write({'nope': 1}) for q in self.env['z.leaf'].other_ids])
";
    let files = files_with(&[
        ("ws/z_a/a_nope.py", class("_name = 'z.nope'", "    nope = fields.Integer()\n")),
        ("ws/z_a/root.py", class("_name = 'z.root'", &records_of("z.other"))),
        ("ws/z_a/z_reader.py", class("_name = 'z.reader'", functions)),
        ("ws/z_a/zz_extension.py", root_with(&records_of("z.nope"))),
    ]);
    let all = with_files(&files, |session, root| reports(session, root, &files));
    assert_eq!(all.get("ws/z_a/z_reader.py"), None);
}

/// The records come by a field that is declared out of the workspace: the file names neither their model nor the one that
/// is extended. `MEMBERS` comes first, then it goes first: a report that did not come cannot stay.
#[test]
fn test_records_of_a_field_out_of_the_workspace() {
    let more = "ws/z_a/more_lib_root.py";
    let with = |members: &str| class("_inherit = 'z.lib.root'", members);
    let mut start = readers("lib", "z.lib.holder", "mid_id");
    // the method of the holder is of an extension in the workspace
    start.push(reader("lib_method_of_extension", "self.env['z.lib.holder'].mid_other().write({'nope': 1})"));
    let mut changed = reporting(&start);
    start.push(("ws/z_a/more_lib_holder.py", class("_inherit = 'z.lib.holder'", "    def mid_other(self):\n        return self.mid_id.other_id\n")));
    start.push(("ws/z_a/more_lib_mid.py", class("_inherit = 'z.lib.mid'", "    alias_id = fields.Many2one(related='other_id')\n")));
    // the model itself is extended, not one that it inherits
    start.push(("ext/z_lib/lib_direct.py", class("_name = 'z.lib.direct'", "    root_id = fields.Many2one('z.lib.root')\n")));
    let direct: Vec<_> = readers("direct", "z.lib.direct", "root_id").into_iter().filter(|(file, _)| !file.ends_with("_alias.py")).collect();
    changed.extend(reporting(&direct));
    start.extend(direct);
    changed.extend(["ws/z_a/more_lib_holder.py", "ws/z_a/more_lib_mid.py", "ws/z_a/lib_leaf.py", "ws/z_a/use_lib_holder.py", "ws/z_a/use_lib_mid.py"]);
    check(&start, &[
        (more, with(MEMBERS), changed.clone()),
        (more, with(""), changed.clone()),
        (more, with(MEMBERS), changed.clone()),
    ]);
    start.push((more, with(MEMBERS)));
    check(&start, &[(more, with(""), changed.clone()), (more, with(MEMBERS), changed)]);
}

/// The field is of a file of the workspace, but not the one with the class of the model that has it.
#[test]
fn test_records_of_a_field_of_an_extension() {
    let more = "ws/z_a/more_root.py";
    let mut start = readers("held", "z.holder", "far_leaf_id");
    // a method of that extension: the file with the class of the model is another one
    start.push(reader("held_method_of_extension", "self.env['z.holder'].far_other().write({'nope': 1})"));
    let changed = [all(), reporting(&start), vec!["ws/z_a/more_alias.py", "ws/z_a/more_holder.py"]].concat();
    start.push(("ws/z_a/more_holder.py", class("_inherit = 'z.holder'", "    far_leaf_id = fields.Many2one('z.leaf')

    def far_other(self):
        return self.far_leaf_id.other_id
")));
    start.push(("ws/z_a/more_alias.py", class("_inherit = 'z.leaf'", "    alias_id = fields.Many2one(related='other_id')\n")));
    start.push((more, root_with(MEMBERS)));
    check(&start, &[
        (more, root_with(""), changed.clone()),
        (more, root_with(MEMBERS), changed.clone()),
        (more, root_with(""), changed),
    ]);
}

/// The field stays, the values it takes do not.
#[test]
fn test_type_of_a_field_of_the_records_of_a_field() {
    let more = "ws/z_a/more_lib_root.py";
    let mut start = readers("lib", "z.lib.holder", "mid_id");
    let changed: Vec<&str> = start.iter().map(|(file, _)| *file).filter(|file| file.contains("_assign")).collect();
    start.push((more, class("_inherit = 'z.lib.root'", FIELD)));
    check(&start, &[
        (more, class("_inherit = 'z.lib.root'", "    late = fields.Char()\n"), changed.clone()),
        (more, class("_inherit = 'z.lib.root'", FIELD), changed),
    ]);
}

/// `z_a` does not depend on `z_b`, that has a field too: when `z_a` loses its own it reports that only `z_b` has the
/// field (OLS03028), and no more once `z_b` loses it as well.
#[test]
fn test_field_left_in_a_module_out_of_the_dependencies() {
    let (near, far) = ("ws/z_a/more_root.py", "ws/z_b/far_root.py");
    let users = ["z.root", "z.leaf"].map(|model| {
        reader(&format!("left_{}", &model[2..]), &format!("self.env['{model}'].browse(1).other_id.write({{'nope': 1}})"))
    });
    let mut files = files_with(&users);
    files.insert(near, root_with(MEMBERS));
    files.insert(far, root_with(MEMBERS));
    with_files(&files, |session, root| {
        let told = |session: &SessionInfo| -> Vec<&'static str> {
            reports(session, root, &files).into_iter().filter(|(_, codes)| codes.iter().any(|(_, code)| code == "OLS03028")).map(|(file, _)| file).collect()
        };
        assert_eq!(told(session), Vec::<&str>::new(), "at start");
        for version in [2, 4] {
            edit(session, root.join(near), version, &root_with(""));
            assert_eq!(told(session), ["ws/z_a/left_leaf.py", "ws/z_a/left_root.py"], "only z_b has the field");
            edit(session, root.join(far), version, &root_with(""));
            assert_eq!(told(session), Vec::<&str>::new(), "no module has it");
            edit(session, root.join(far), version + 1, &root_with(MEMBERS));
            edit(session, root.join(near), version + 1, &root_with(MEMBERS));
        }
    });
}

/// `z_a` does not depend on `z_b`, that adds a value, a field and a method: what `z_a` reports of them (OLS03034,
/// OLS03035, OLS05086, OLS05087) goes and comes with them.
#[test]
fn test_members_that_a_module_out_of_the_dependencies_adds() {
    let far = "ws/z_b/far_doc.py";
    let use_doc = |name: &str, code: &str| class(&format!("_name = 'z.use.{name}'"), &format!("    def use(self):\n        return self.env['z.doc'].browse(1).{code}\n"));
    let without = class("_inherit = 'z.doc'", "");
    let start = [
        ("ws/z_a/a_doc.py", class("_name = 'z.doc'", "    kind = fields.Selection([('a', 'A')])\n")),
        ("ws/z_a/use_kind.py", use_doc("kind", "kind == 'b'")),
        ("ws/z_a/use_brand.py", use_doc("brand", "brand")),
        ("ws/z_a/leaf.xml", S!("<odoo>
    <record id=\"a_view\" model=\"ir.ui.view\">
        <field name=\"name\">a.view</field>
        <field name=\"model\">z.doc</field>
        <field name=\"arch\" type=\"xml\">
            <form>
                <field name=\"brand\"/>
                <button name=\"do_it\" type=\"object\"/>
            </form>
        </field>
    </record>
</odoo>
")),
        (far, without.clone()),
    ];
    let with = class("_inherit = 'z.doc'", "    kind = fields.Selection(selection_add=[('b', 'B')])\n    brand = fields.Char()\n\n    def do_it(self): ...\n");
    let changed = vec!["ws/z_a/leaf.xml", "ws/z_a/use_brand.py", "ws/z_a/use_kind.py"];
    check(&start, &[(far, with.clone(), changed.clone()), (far, without, changed.clone()), (far, with, changed)]);
}

/// The values of the field are those of a constant of another file.
#[test]
fn test_values_of_a_constant_of_another_file() {
    let constants = "ws/z_a/a_consts.py";
    let use_kind = |name: &str| class(&format!("_name = 'z.use.{name}'"), "    def use(self):\n        return self.env['z.doc'].browse(1).kind == 'b'\n");
    let without = S!("STATES = [('a', 'A')]\n");
    let start = [
        (constants, without.clone()),
        ("ws/z_a/a_doc.py", class("_name = 'z.doc'", "    kind = fields.Selection(STATES)\n").replace("models\n\n", "models\nfrom .a_consts import STATES\n\n")),
        ("ws/z_a/use_kind.py", use_kind("kind")),
        ("ws/z_c/use_kind_far.py", use_kind("kind.far")),
    ];
    let with = S!("STATES = [('a', 'A'), ('b', 'B')]\n");
    let changed = vec!["ws/z_a/use_kind.py", "ws/z_c/use_kind_far.py"];
    check(&start, &[(constants, with.clone(), changed.clone()), (constants, without, changed.clone()), (constants, with, changed)]);
}

/// The models in between are declared out of the workspace.
#[test]
fn test_models_out_of_the_workspace() {
    let more = "ws/z_a/more_lib_root.py";
    let changed = vec!["ws/z_a/lib_leaf.py", "ws/z_a/use_lib_holder.py", "ws/z_a/use_lib_mid.py"];
    check(&[], &[
        (more, class("_inherit = 'z.lib.root'", FIELD), changed.clone()),
        (more, class("_inherit = 'z.lib.root'", ""), changed),
    ]);
}

/// `z_b` extends `z.root`: only `z_c`, that depends on it, sees the field, though `z.mid` that it inherits does not.
#[test]
fn test_extension_in_a_module_that_few_depend_on() {
    let far = "ws/z_b/far_root.py";
    let changed = vec!["ws/z_c/far.py", "ws/z_c/use_far.py"];
    check(&[], &[(far, root_with(FIELD), changed.clone()), (far, root_with(""), changed)]);
}

/// The file that adds the field is not open: it is deleted and created again.
#[test]
fn test_extension_deleted_and_created_on_disk() {
    let mut files = files();
    let more = "ws/z_a/more_root.py";
    let without = with_files(&files, |session, root| reports(session, root, &files));
    files.insert(more, root_with(FIELD));
    with_files(&files, |session, root| {
        let with = reports(session, root, &files);
        let path = root.join(more);
        let mut watched = |typ: FileChangeType| {
            Odoo::handle_did_change_watched_files(session, DidChangeWatchedFilesParams { changes: vec![FileEvent { uri: FileMgr::pathname2uri(&path.sanitize()), typ }] });
            BuildScheduler::process_rebuilds(session, false);
            let mut now = reports(session, root, &files);
            // the import of the deleted file
            now.remove("ws/z_a/__init__.py");
            now
        };
        for _ in 0..2 {
            fs::remove_file(&path).unwrap();
            assert_eq!(watched(FileChangeType::DELETED), without, "deleted");
            fs::write(&path, &files[more]).unwrap();
            assert_eq!(watched(FileChangeType::CREATED), with, "created again");
        }
    });
}

/// What an edit asks to validate: each file that uses a model that has the one of the edit, and no other.
#[test]
fn test_files_queued() {
    let by_lib_field = "ws/z_a/lib_assign.py";
    let by_lib_field_of_other = "ws/z_a/lib_other.py";
    let files = files_with(&[
        ("ws/z_a/more_root.py", root_with(FIELD)),
        ("ws/z_b/far_root.py", root_with(FIELD)),
        ("ws/z_a/more_lib_root.py", class("_inherit = 'z.lib.root'", FIELD)),
        reader("lib_assign", "self.env['z.lib.holder'].mid_id.late = 'x'"),
        reader("lib_other", "self.env['z.lib.holder'].number_id.late = 'x'"),
        reader("lib_name", "return self.env['z.lib.holder'].mid_id.name"),
        ("ext/z_lib/lib_more_holder.py", class("_inherit = 'z.lib.holder'", "    number_id = fields.Many2one('z.lib.number')\n")),
        ("ext/z_lib/lib_number.py", class("_name = 'z.lib.number'", "")),
    ]);
    with_files(&files, |session, root| {
        let mut symbols: Vec<(&str, SourceFileKey)> = vec![];
        for &file in files.keys().filter(|file| !file.contains("/__")) {
            let symbol = SyncOdoo::get_symbol_of_opened_file(session, &root.join(file)).expect("the file is loaded");
            symbols.push((file, symbol));
        }
        let mut queued_by = |edited: &str| {
            let symbol = symbols.iter().find(|(file, _)| *file == edited).unwrap().1;
            SymbolTable::invalidate(session, symbol, BuildSteps::ARCH_EVAL);
            let queued: Vec<&str> = symbols.iter().filter(|(_, symbol)| BuildScheduler::is_queued(session, *symbol)).map(|(file, _)| *file).collect();
            BuildScheduler::process_rebuilds(session, false);
            assert_eq!(BuildScheduler::get_rebuild_queue_size(session), 0, "the rebuild ends");
            queued
        };
        let by_root = queued_by("ws/z_a/more_root.py");
        for file in all() {
            assert!(by_root.contains(&file), "{file} is asked by an extension of z.root");
        }
        for file in ["ws/z_a/other.py", "ws/z_a/lib_leaf.py", "ws/z_a/use_lib_holder.py", "ws/z_a/use_lib_mid.py", "ws/z_a/more_base.py"] {
            assert!(!by_root.contains(&file), "{file} is not asked by an extension of z.root");
        }
        assert_eq!(queued_by("ws/z_b/far_root.py"), ["ws/z_b/far_root.py", "ws/z_c/far.py", "ws/z_c/use_far.py"], "only what depends on z_b");
        assert_eq!(queued_by("ws/z_a/deep.py"), ["ws/z_a/deep.py", "ws/z_a/use_deep.py"], "nothing of what the model inherits");
        // the extension gives `late` only
        let by_lib_root = queued_by("ws/z_a/more_lib_root.py");
        assert!(by_lib_root.contains(&by_lib_field), "{by_lib_root:?}");
        assert!(!by_lib_root.contains(&by_lib_field_of_other) && !by_lib_root.contains(&"ws/z_a/lib_name.py"), "{by_lib_root:?}");
        // Find References searches the dependents: those that come to the model by a field are kept apart
        for (file, model) in [("ws/z_a/path_leaf_search.py", "z.leaf"), (by_lib_field, "z.lib.mid")] {
            let by_field = symbols.iter().find(|(other, _)| *other == file).unwrap().1;
            assert!(!session.model_mgr().get_model(model).unwrap().dependents.contains(&by_field), "{file}");
        }
    });
}

/// The reports of a closed file out of the workspace are not shown: through a model in between, or if it comes to the model
/// by a field, it is not asked, but it is validated when it is opened.
#[test]
fn test_files_out_of_the_workspace() {
    let mut files = files();
    // `z_d` depends on the edited module, and is loaded for `z_e` of the workspace
    let used = ["ext/z_d/far.py", "ext/z_d/use_far.py", "ext/z_d/by_field.py", "ext/z_d/deleg.py"];
    files.insert(used[0], class("_name = 'z.d.far'; _inherit = 'z.leaf'", ORDER));
    files.insert(used[1], user("z.d.use.far", "z.leaf"));
    files.insert("ext/z_d/__init__.py", S!("from . import far, use_far, by_field, deleg\n"));
    // of the model that is edited itself. A path, that reports without the field as the others do
    files.insert(used[2], path_search("z.d.by.field", "root_id"));
    files.insert(used[3], files["ws/z_a/deleg.py"].replace("'z.deleg'", "'z.d.deleg'"));
    files.insert("ext/z_d/__manifest__.py", S!("{'name': 'z_d', 'depends': ['z_a']}\n"));
    files.insert("ws/z_e/__init__.py", S!(""));
    files.insert("ws/z_e/__manifest__.py", S!("{'name': 'z_e', 'depends': ['z_d']}\n"));
    with_files(&files, |session, root| {
        let more = root.join("ws/z_a/more_root.py");
        let more_symbol = SyncOdoo::get_symbol_of_opened_file(session, &more).unwrap();
        SymbolTable::invalidate(session, more_symbol, BuildSteps::ARCH_EVAL);
        for file in used {
            let symbol = SyncOdoo::get_symbol_of_opened_file(session, &root.join(file)).unwrap();
            assert!(!session.st().in_workspace(symbol.into()));
            assert!(!BuildScheduler::is_queued(session, symbol), "{file} is closed");
        }
        BuildScheduler::process_rebuilds(session, false);

        // open, then closed when the field changes, then open again
        let mut version = 2;
        for file in used {
            let path = root.join(file);
            for (members, has_reports) in [("", true), (FIELD, false), ("", true)] {
                edit(session, more.clone(), version, &root_with(members));
                assert_eq!(published(session, &path), Vec::<Vec<_>>::new(), "{file} is closed");
                let shown = with_opened(session, &path, |session| {
                    let all = reports(session, root, &files).remove(file).unwrap_or_default();
                    let shown = published(session, &path);
                    // nothing of before the edit in between
                    assert!(shown.iter().all(|list| list.is_empty() || *list == all), "{file}: {shown:?}, it has {all:?}");
                    shown.last().cloned()
                });
                match shown {
                    Some(shown) => assert_eq!(!shown.is_empty(), has_reports, "{file} is opened after the edit to {members:?}: {shown:?}"),
                    None => assert!(!has_reports, "{file} is opened after the edit to {members:?}: nothing is published"),
                }
                version += 1;
            }
            with_opened(session, &path, |session| {
                published(session, &path);
                for (members, has_reports) in [(FIELD, false), ("", true)] {
                    edit(session, more.clone(), version, &root_with(members));
                    let all = reports(session, root, &files).remove(file).unwrap_or_default();
                    assert_eq!(!all.is_empty(), has_reports, "{file} is open at the edit to {members:?}");
                    assert_eq!(published(session, &path), [all], "{file} is open at the edit to {members:?}");
                    version += 1;
                }
            });
        }
    });
}

/// Runs `test` while the editor has `file` open.
fn with_opened<R>(session: &mut SessionInfo, file: &Path, test: impl FnOnce(&mut SessionInfo) -> R) -> R {
    let uri = FileMgr::pathname2uri(&file.sanitize());
    Odoo::handle_did_open(session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: fs::read_to_string(file).unwrap() },
    });
    let result = test(session);
    Odoo::handle_did_close(session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri } });
    result
}

/// All models have `base`, that is not followed: neither from an extension of it, nor from a model that it inherits.
#[test]
fn test_base_does_not_spread() {
    let mut files = files();
    let other = "ws/z_a/other.py";
    let more = "ws/z_a/more_base.py";
    files.insert(more, class("_inherit = ['base', 'z.root']", ""));
    with_files(&files, |session, root| {
        let info = session.file_mgr().get_file_info(&root.join(other).sanitize()).expect("the file is read");
        assert_eq!(reports(session, root, &files)[other], [(7, S!("OLS03014"))], "at start");
        session.file_mgr_mut()[info].replace_diagnostics(DiagnosticSource::PY_VALIDATION, vec![]);
        for (version, file, head) in [(2, more, "_inherit = ['base', 'z.root']"), (2, "ws/z_a/more_root.py", "_inherit = 'z.root'")] {
            for (version, members) in [(version, METHOD), (version + 1, "")] {
                edit(session, root.join(file), version, &class(head, members));
                assert_eq!(reports(session, root, &files).get(other), None, "{file} does not validate it again");
            }
        }
    });
}
