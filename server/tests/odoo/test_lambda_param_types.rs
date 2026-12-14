//! types-r10 T1: the parameter of a lambda in a class body (`self.z_ids.filtered(lambda zz: ...)`) is typed with a
//! model that is defined in a later file of the module: after validation it is that model, not `Any`.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::DidOpenTextDocumentParams;
use lsp_types::TextDocumentItem;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::utils::PathSanitizer;
use odoo_ls_server::S;

// `m` is imported before `z`: when the class body of `m` is evaluated, `m1.z` is not registered yet
const MODEL_M: &str = "from odoo import fields, models


class M(models.Model):
    _name = 'm1.m'
    _description = 'm'

    z_ids = fields.One2many('m1.z', 'm_id')
    picked = fields.Many2many('m1.z', default=lambda self: self.z_ids.filtered(lambda zz: zz.val))
    searched = fields.Many2many('m1.z', default=lambda self: self.env['m1.z'].search([]).filtered(lambda zs: zs.val))
";

const MODEL_Z: &str = "from odoo import fields, models


class Z(models.Model):
    _name = 'm1.z'
    _description = 'z'

    val = fields.Boolean()
    m_id = fields.Many2one('m1.m')
";

#[test]
fn test_lambda_parameter_of_a_model_defined_in_a_later_file() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("lp_module");
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("__manifest__.py"), "{'name': 'lp_module', 'depends': ['base']}\n").unwrap();
    fs::write(module.join("__init__.py"), "from . import m\nfrom . import z\n").unwrap();
    fs::write(module.join("m.py"), MODEL_M).unwrap();
    fs::write(module.join("z.py"), MODEL_Z).unwrap();

    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);

    let path = module.join("m.py").sanitize();
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path), language_id: S!("python"), version: 1, text: S!(MODEL_M) },
    });
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).expect("the file");
    let file_info = session.file_mgr().get_file_info(&path).expect("the file info");
    // validation of the file (and of the module's models) is part of asking for its diagnostics
    let _ = crate::common::get_diagnostics_for_path(&mut session, &path);

    // the usage of the parameter in the body of each lambda
    let mut failures = vec![];
    for (line_text, word) in [("picked =", "zz"), ("searched =", "zs")] {
        let (line, text) = MODEL_M.lines().enumerate().find(|(_, l)| l.contains(line_text)).unwrap();
        // the second occurrence: `zz.val` (the first is the parameter itself)
        let character = text.match_indices(word).nth(1).unwrap().0 as u32 + 1;
        let hover = crate::common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, character).unwrap_or_default();
        let shown = hover.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string();
        if !shown.ends_with(&format!("{word}: m1.z")) {
            failures.push(format!("`{word}`: shows `{shown}`, expected `... {word}: m1.z`"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// The model of the parameter is rebuilt (its file is edited, the model stays): the dependents are validated again and
/// the parameter still shows the model, not `Any`.
#[test]
fn test_lambda_parameter_after_the_model_file_is_edited() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("lp_module");
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("__manifest__.py"), "{'name': 'lp_module', 'depends': ['base']}\n").unwrap();
    fs::write(module.join("__init__.py"), "from . import m\nfrom . import z\n").unwrap();
    fs::write(module.join("m.py"), MODEL_M).unwrap();
    fs::write(module.join("z.py"), MODEL_Z).unwrap();

    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);

    let path = module.join("m.py").sanitize();
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path), language_id: S!("python"), version: 1, text: S!(MODEL_M) },
    });
    let z_path = module.join("z.py").sanitize();
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&z_path), language_id: S!("python"), version: 1, text: S!(MODEL_Z) },
    });
    let _ = crate::common::get_diagnostics_for_path(&mut session, &path);

    let shown = |session: &mut odoo_ls_server::threads::SessionInfo| -> Vec<String> {
        let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).expect("the file");
        let file_info = session.file_mgr().get_file_info(&path).expect("the file info");
        let mut result = vec![];
        for (line_text, word) in [("picked =", "zz"), ("searched =", "zs")] {
            let (line, text) = MODEL_M.lines().enumerate().find(|(_, l)| l.contains(line_text)).unwrap();
            let character = text.match_indices(word).nth(1).unwrap().0 as u32 + 1;
            let hover = crate::common::get_hover_markdown(session, file_symbol, file_info, line as u32, character).unwrap_or_default();
            result.push(hover.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string());
        }
        result
    };
    let before = shown(&mut session);
    assert!(before[0].ends_with("zz: m1.z") && before[1].ends_with("zs: m1.z"), "before the edit: {before:?}");

    // a new field: the model stays, its class is built again
    let edited = format!("{MODEL_Z}    extra = fields.Char()\n");
    Odoo::handle_did_change(&mut session, lsp_types::DidChangeTextDocumentParams {
        text_document: lsp_types::VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&z_path), version: 2 },
        content_changes: vec![lsp_types::TextDocumentContentChangeEvent { range: None, range_length: None, text: edited }],
    });
    BuildScheduler::process_rebuilds(&mut session, false);
    // the dependents are validated again as part of asking for the diagnostics
    let _ = crate::common::get_diagnostics_for_path(&mut session, &path);
    let after = shown(&mut session);
    assert!(after[0].ends_with("zz: m1.z") && after[1].ends_with("zs: m1.z"), "after the edit of z.py: {after:?}");
}
