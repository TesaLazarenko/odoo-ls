//! The file that declares a model (`_name`) is validated again when another file adds a member to the model or takes one
//! away, as the files that extend it are: only for its own models, and only when the other file is in its dependencies.

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_types::{Diagnostic, DidChangeTextDocumentParams, DidChangeWatchedFilesParams, DidOpenTextDocumentParams, FileChangeType, FileEvent, NumberOrString, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::constants::{BuildStatus, BuildSteps, DiagnosticSource};
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::diagnostics::{DiagnosticCode, DiagnosticSetting};
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::core::symbols::SymbolTable;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

/// The declaration of `open.st`, that uses a field and two methods it does not declare.
const DECLARATION: &str = "from odoo import fields, models


class St(models.Model):
    _name = 'open.st'
    _description = 'St'
    _order = 'late_field'
    _rec_name = 'late_field'

    total = fields.Integer(compute='_late_compute')

    def use(self):
        self.create({'late_field': 1})
        self.search([('late_field', '=', 1)])
        self.late_method()
        value = self.late_field
        return value
";
/// `open.heir` inherits `open.mixin`; `late_field` is a field of neither.
const HEIR: &str = "from odoo import models


class Heir(models.Model):
    _name = 'open.heir'
    _inherit = ['open.mixin']
    _description = 'Heir'
    _order = 'late_field'
";
const MIXIN: &str = "from odoo import models


class Mixin(models.AbstractModel):
    _name = 'open.mixin'
    _description = 'Mixin'
";
/// A model with no other link to the others.
const OTHER: &str = "from odoo import models


class Other(models.Model):
    _name = 'open.other'
    _description = 'Other'
    _order = 'late_field'
";
const FIELD: &str = "    late_field = fields.Integer()\n";
const METHODS: &str = "    def _late_compute(self): ...\n    def late_method(self): ...\n";

/// A file that extends `model` with `members`.
fn extension(model: &str, members: &str) -> String {
    format!("from odoo import fields, models\n\n\nclass Extension(models.Model):\n    _inherit = '{model}'\n\n{members}")
}

/// `ws/st_m` declares the models and extends them, `ws/st_n` depends on it and extends `open.st` too. `ext/st_e`, out
/// of the workspace, declares `open.ext`.
fn write_modules(root: &Path) {
    for (file, content) in [
        ("ws/st_m/__manifest__.py", S!("{'name': 'st_m', 'depends': ['st_e']}\n")),
        ("ws/st_m/__init__.py", S!("from . import st, mixin, heir, other, more_st, more_heir, more_mixin, more_other\n")),
        ("ws/st_m/st.py", S!(DECLARATION)),
        ("ws/st_m/mixin.py", S!(MIXIN)),
        ("ws/st_m/heir.py", S!(HEIR)),
        ("ws/st_m/other.py", S!(OTHER)),
        ("ws/st_m/more_st.py", extension("open.st", "")),
        ("ws/st_m/more_heir.py", extension("open.heir", "")),
        ("ws/st_m/more_mixin.py", extension("open.mixin", "")),
        ("ws/st_m/more_other.py", extension("open.other", "")),
        ("ws/st_n/__manifest__.py", S!("{'name': 'st_n', 'depends': ['st_m']}\n")),
        ("ws/st_n/__init__.py", S!("from . import far_st\n")),
        ("ws/st_n/far_st.py", extension("open.st", "")),
        ("ext/st_e/__manifest__.py", S!("{'name': 'st_e', 'depends': ['base']}\n")),
        ("ext/st_e/__init__.py", S!("from . import ext\n")),
        ("ext/st_e/ext.py", OTHER.replace("open.other", "open.ext")),
    ] {
        fs::create_dir_all(root.join(file).parent().unwrap()).unwrap();
        fs::write(root.join(file), content).unwrap();
    }
}

/// Runs `test` with the modules of [`write_modules`] loaded.
fn with_modules(test: impl FnOnce(&mut SessionInfo, &Path)) {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    write_modules(&root);
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_diagnostic_setting(DiagnosticCode::OLS03034, DiagnosticSetting::Warning);
    config.set_string_list(ConfigKey::AddonsPaths, [root.join("ext").sanitize(), root.join("ws").sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.join("ws").sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    test(&mut session, &root);
}

/// The reports of `file`: line and code.
fn codes(session: &SessionInfo, file: PathBuf) -> Vec<(u32, String)> {
    let info = session.file_mgr().get_file_info(&file.sanitize()).expect("the file is read");
    lines_and_codes(FileInfo::lsp_diagnostics(session, info).unwrap().1)
}

/// The reports of `file` that the client got since the last call, `None` if it got none.
fn published(session: &mut SessionInfo, file: &Path) -> Option<Vec<(u32, String)>> {
    let path = file.sanitize();
    crate::common::get_diagnostics_for_paths(session, std::slice::from_ref(&path)).remove(&path).map(lines_and_codes)
}

fn lines_and_codes(diagnostics: Vec<Diagnostic>) -> Vec<(u32, String)> {
    let mut codes: Vec<(u32, String)> = diagnostics.into_iter().map(|d| match d.code {
        Some(NumberOrString::String(code)) => (d.range.start.line + 1, code),
        code => panic!("{code:?}"),
    }).collect();
    codes.sort();
    codes
}

fn expected(codes: &[(u32, &str)]) -> Vec<(u32, String)> {
    codes.iter().map(|(line, code)| (*line, S!(*code))).collect()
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

fn symbol(session: &mut SessionInfo, file: PathBuf) -> SourceFileKey {
    SyncOdoo::get_symbol_of_opened_file(session, &file).expect("the file is loaded")
}

/// Forgets the reports of the validation of `file`: they come back only if it is validated again.
fn forget_validation(session: &mut SessionInfo, file: PathBuf) {
    let info = session.file_mgr().get_file_info(&file.sanitize()).expect("the file is read");
    session.file_mgr_mut()[info].replace_diagnostics(DiagnosticSource::PY_VALIDATION, vec![]);
}

const NO_FIELD: [(u32, &str); 4] = [(7, "OLS03014"), (8, "OLS03014"), (13, "OLS03014"), (14, "OLS03011")];
const NO_METHOD: [(u32, &str); 2] = [(10, "OLS03018"), (15, "OLS03034")];

/// What `st.py` reports without the field, without the methods.
fn missing(field: bool, methods: bool) -> Vec<(u32, String)> {
    let mut codes = vec![];
    if field {
        codes.extend(expected(&NO_FIELD));
    }
    if methods {
        codes.extend(expected(&NO_METHOD));
    }
    codes.sort();
    codes
}

#[test]
fn test_declaration_after_a_field_is_added_and_removed() {
    with_modules(|session, root| {
        let (st, more) = (root.join("ws/st_m/st.py"), root.join("ws/st_m/more_st.py"));
        assert_eq!(codes(session, st.clone()), missing(true, true), "at start");
        assert_eq!(published(session, &st), Some(missing(true, true)), "published at start");
        for (version, members, field) in [(2, FIELD, false), (3, "", true), (4, FIELD, false)] {
            edit(session, more.clone(), version, &extension("open.st", members));
            assert_eq!(codes(session, st.clone()), missing(field, true), "with {members:?}");
            assert_eq!(published(session, &st), Some(missing(field, true)), "published with {members:?}");
        }
    });
}

/// The file that adds the field is not open: it changes on the disk, is deleted and is created again.
#[test]
fn test_declaration_after_the_extension_is_deleted_and_created() {
    with_modules(|session, root| {
        let (st, more) = (root.join("ws/st_m/st.py"), root.join("ws/st_m/more_st.py"));
        let text = extension("open.st", FIELD);
        fs::write(&more, &text).unwrap();
        watched(session, &more, FileChangeType::CHANGED);
        assert_eq!(codes(session, st.clone()), missing(false, true), "the field is added");
        for _ in 0..2 {
            fs::remove_file(&more).unwrap();
            watched(session, &more, FileChangeType::DELETED);
            assert_eq!(codes(session, st.clone()), missing(true, true), "deleted");
            fs::write(&more, &text).unwrap();
            watched(session, &more, FileChangeType::CREATED);
            assert_eq!(codes(session, st.clone()), missing(false, true), "created again");
        }
    });
}

#[test]
fn test_declaration_after_a_method_is_added_and_removed() {
    with_modules(|session, root| {
        let (st, more) = (root.join("ws/st_m/st.py"), root.join("ws/st_m/more_st.py"));
        for (version, members, methods) in [(2, METHODS, false), (3, "", true)] {
            edit(session, more.clone(), version, &extension("open.st", members));
            assert_eq!(codes(session, st.clone()), missing(true, methods), "with {members:?}");
        }
    });
}

/// The types evaluated in the functions of the declaration follow, not only its reports.
#[test]
fn test_type_in_the_declaration_after_the_field_changes() {
    with_modules(|session, root| {
        let (st, more) = (root.join("ws/st_m/st.py"), root.join("ws/st_m/more_st.py"));
        for (version, field, shown) in [(2, "Integer", "int"), (3, "Char", "str"), (4, "Integer", "int")] {
            edit(session, more.clone(), version, &extension("open.st", &format!("    late_field = fields.{field}()\n")));
            let file = symbol(session, st.clone());
            let info = session.file_mgr().get_file_info(&st.sanitize()).unwrap();
            let hover = crate::common::get_hover_markdown(session, file, info, 16, 16).unwrap_or_default();
            assert!(hover.contains(&format!("value: {shown}")), "fields.{field}: got {hover:?}");
        }
    });
}

/// A model with a mixin: when the model itself is extended, and when the mixin is.
#[test]
fn test_declaration_of_a_model_with_a_mixin() {
    with_modules(|session, root| {
        let heir = root.join("ws/st_m/heir.py");
        let no_field = expected(&[(8, "OLS03014")]);
        assert_eq!(codes(session, heir.clone()), no_field, "at start");
        for (file, model) in [("ws/st_m/more_heir.py", "open.heir"), ("ws/st_m/more_mixin.py", "open.mixin")] {
            edit(session, root.join(file), 2, &extension(model, FIELD));
            assert_eq!(codes(session, heir.clone()), [], "{model} has the field");
            edit(session, root.join(file), 3, &extension(model, ""));
            assert_eq!(codes(session, heir.clone()), no_field, "{model} lost the field");
        }
    });
}

/// A module that the one of the declaration does not depend on adds the field: the declaration still does not see it,
/// and is not validated again. Nor is the declaration of another model by an edit in its own module.
#[test]
fn test_declarations_left_as_they_are() {
    with_modules(|session, root| {
        let (st, other) = (root.join("ws/st_m/st.py"), root.join("ws/st_m/other.py"));
        let no_field = expected(&[(7, "OLS03014")]);
        assert_eq!(codes(session, other.clone()), no_field, "at start");
        assert_eq!(codes(session, st.clone()), missing(true, true), "at start");
        edit(session, root.join("ws/st_n/far_st.py"), 2, &extension("open.st", FIELD));
        assert_eq!(codes(session, st.clone()), missing(true, true), "the field is out of its dependencies");

        forget_validation(session, st.clone());
        forget_validation(session, other.clone());
        edit(session, root.join("ws/st_n/far_st.py"), 3, &extension("open.st", ""));
        assert_eq!(codes(session, st.clone()), [], "not validated by an edit out of its dependencies");
        edit(session, root.join("ws/st_m/more_st.py"), 2, &extension("open.st", METHODS));
        assert_eq!(codes(session, st), missing(true, false), "validated by an edit in its module");
        assert_eq!(codes(session, other.clone()), [], "another model: not validated");
        edit(session, root.join("ws/st_m/more_other.py"), 2, &extension("open.other", METHODS));
        assert_eq!(codes(session, other), no_field, "validated by an extension of its model");
    });
}

/// What an edit asks to validate: the declaration for its extension, neither for the other. A declaration out of the
/// workspace is not asked.
#[test]
fn test_files_queued_by_an_extension() {
    with_modules(|session, root| {
        let mut file = |path: &str| symbol(session, root.join(path));
        let (st, other, more, far) = (file("ws/st_m/st.py"), file("ws/st_m/other.py"), file("ws/st_m/more_st.py"), file("ws/st_n/far_st.py"));
        let ext = file("ext/st_e/ext.py");
        SymbolTable::invalidate(session, far, BuildSteps::ARCH_EVAL);
        assert!(BuildScheduler::is_queued(session, far));
        assert!(!BuildScheduler::is_queued(session, st) && !BuildScheduler::is_queued(session, more), "out of their dependencies");
        BuildScheduler::process_rebuilds(session, false);

        SymbolTable::invalidate(session, more, BuildSteps::ARCH_EVAL);
        assert!(BuildScheduler::is_queued(session, st), "its model is extended");
        assert!(!BuildScheduler::is_queued(session, other), "another model");
        BuildScheduler::process_rebuilds(session, false);
        assert_eq!(BuildScheduler::get_rebuild_queue_size(session), 0, "the rebuild ends");

        SymbolTable::invalidate(session, st, BuildSteps::VALIDATION);
        assert!(BuildScheduler::is_queued(session, st));
        assert!(!BuildScheduler::is_queued(session, more), "the validation of the declaration asks nothing");
        BuildScheduler::process_rebuilds(session, false);

        // validated as an open file of Odoo is
        assert!(!session.st().in_workspace(ext.into()));
        SymbolTable::invalidate(session, ext, BuildSteps::VALIDATION);
        assert!(BuildScheduler::is_queued(session, ext));
        assert_eq!(session.st().build_status(ext.into(), BuildSteps::VALIDATION), BuildStatus::PENDING);
        BuildScheduler::process_rebuilds(session, false);
        assert_eq!(session.st().build_status(ext.into(), BuildSteps::VALIDATION), BuildStatus::DONE, "it is validated");
        let dependents = |model: &str| &session.model_mgr().get_model(model).unwrap().dependents;
        assert!(dependents("open.st").contains(&st) && !dependents("open.ext").contains(&ext), "out of the workspace");
    });
}
