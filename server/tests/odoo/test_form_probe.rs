//! `odoo.tests.Form`: fields of the edited model on the form, for hover and completion only.
use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{CompletionResponse, DidOpenTextDocumentParams, TextDocumentItem};
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use odoo_ls_server::S;

const MODEL: &str = "from odoo import fields, models
from odoo.tests import Form


class Probe(models.Model):
    _name = 'wfp.probe'
    _description = 'probe'

    name = fields.Char()
    qty = fields.Integer()
    partner_id = fields.Many2one('res.partner')
    line_ids = fields.One2many('wfp.probe.line', 'probe_id')

    def run_form(self):
        f = Form(self.env['wfp.probe'])
        f.name = 'x'
        f.name.upper()
        f.qty
        f.partner_id
        f.line_ids.new()
        f.line_ids.new().name
        f.nonexistent
        f.na
        with Form(self.env['wfp.probe']) as managed:
            managed.qty
        return f.save().name


class ProbeLine(models.Model):
    _name = 'wfp.probe.line'
    _description = 'line'

    probe_id = fields.Many2one('wfp.probe')
    name = fields.Char()
";

fn hover_on(session: &mut SessionInfo, file_symbol: odoo_ls_server::core::symbols::symbol_keys::SourceFileKey, file_info: odoo_ls_server::core::file_mgr::FileInfoKey, needle: &str, word: &str) -> String {
    let (line, text) = MODEL.lines().enumerate().find(|(_, l)| l.contains(needle)).unwrap();
    let character = text.find(word).unwrap() as u32 + 1;
    crate::common::get_hover_markdown(session, file_symbol, file_info, line as u32, character).unwrap_or_default()
}

#[test]
fn test_form_fields_hover_and_completion() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("wfp");
    fs::create_dir_all(&module).unwrap();
    fs::write(module.join("__manifest__.py"), "{'name': 'wfp', 'depends': ['base']}\n").unwrap();
    fs::write(module.join("__init__.py"), "from . import models\n").unwrap();
    fs::write(module.join("models.py"), MODEL).unwrap();

    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = module.join("models.py").sanitize();
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: FileMgr::pathname2uri(&path), language_id: S!("python"), version: 1, text: S!(MODEL) },
    });
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).expect("the file");
    let file_info = session.file_mgr().get_file_info(&path).expect("the file info");
    let diagnostics = crate::common::get_diagnostics_for_path(&mut session, &path);
    assert!(diagnostics.is_empty(), "unexpected diagnostics: {:?}", diagnostics.iter().map(|d| (d.range.start.line, &d.code, &d.message)).collect::<Vec<_>>());

    let cases = [
        ("f.name.upper()", "name", "name: str"),
        ("f.qty", "qty", "qty: int"),
        ("f.partner_id", "partner_id", "partner_id: res.partner"),
        ("f.line_ids.new()", "line_ids", "O2MProxy"),
        ("f.save().name", "name", "name: str"),
        ("managed.qty", "qty", "qty: int"),
    ];
    for (needle, word, want) in cases {
        let shown = hover_on(&mut session, file_symbol, file_info, needle, word);
        assert!(shown.contains(want), "hover on `{needle}` should show `{want}`: {shown}");
    }
    let (line, text) = MODEL.lines().enumerate().find(|(_, l)| l.trim() == "f.na").unwrap();
    let character = (text.find("f.na").unwrap() + 4) as u32;
    let items = match CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, line as u32, character) {
        Some(CompletionResponse::List(list)) => list.items,
        _ => vec![],
    };
    let labels: Vec<String> = items.iter().map(|item| item.label.clone()).collect();
    assert!(labels.contains(&"name".to_string()), "completion on `f.na`: {labels:?}");
    assert!(!labels.contains(&"save".to_string()), "completion filtered by prefix `na`: {labels:?}");
    let name_item = items.iter().find(|item| item.label == "name").unwrap();
    assert!(name_item.detail.as_deref().is_some_and(|detail| detail.contains("str")), "completion detail of `name`: {:?}", name_item.detail);
}
