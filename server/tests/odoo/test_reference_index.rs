//! The index of the references of models (`SyncOdoo::reference_index`): a search that reads it finds what
//! a search without it finds, also after the file or what it depends on was edited.

use std::fs;

use assert_fs::TempDir;
use lsp_types::{
    DidChangeTextDocumentParams, DidOpenTextDocumentParams, Location, PartialResultParams, Position, TextDocumentContentChangeEvent,
    TextDocumentItem, VersionedTextDocumentIdentifier, WorkDoneProgressParams,
};
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use odoo_ls_server::S;

const A: &str = "from odoo import fields, models


class RefA(models.Model):
    _name = 'ws.ref.a'
    _description = 'a'

    def run(self):
        first = self.env['ws.ref.a'].browse(1)
        late = self.env['ws.ref.b'].browse(1).x_a.sudo()
        for record in self.env['ws.ref.a'].search([]):
            record.ensure_one()
        return first, late

    def both(self, flag):
        return self.pick(flag)

    def pick(self, flag):
        if flag:
            return self.env['ws.ref.a']
        return 'ws.ref.a'
";

const B: &str = "from odoo import fields, models


class RefB(models.Model):
    _name = 'ws.ref.b'
    _description = 'b'

    name = fields.Char()
";

fn references(session: &mut SessionInfo, uri: &lsp_types::Uri) -> Vec<(String, u32, u32, u32, u32)> {
    let found = Odoo::handle_references(session, lsp_types::ReferenceParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: uri.clone() },
            // `_name = 'ws.ref.a'`
            position: Position::new(4, 14),
        },
        context: lsp_types::ReferenceContext { include_declaration: true },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    }).unwrap().unwrap_or_default();
    let mut found: Vec<_> = found.into_iter().map(|Location { uri, range }| {
        (uri.as_str().rsplit('/').next().unwrap().to_string(), range.start.line, range.start.character, range.end.line, range.end.character)
    }).collect();
    found.sort();
    found
}

/// Without the index, then with it twice: made by the first search, read by the second.
fn same_with_index(session: &mut SessionInfo, uri: &lsp_types::Uri, what: &str) -> Vec<(String, u32, u32, u32, u32)> {
    session.sync_odoo.reference_index = false;
    let plain = references(session, uri);
    session.sync_odoo.reference_index = true;
    assert_eq!(references(session, uri), plain, "{what}: the index is made");
    assert_eq!(references(session, uri), plain, "{what}: the index is read");
    session.sync_odoo.reference_index = false;
    plain
}

#[test]
fn test_reference_index_follows_edits() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_r");
    fs::create_dir_all(&module).unwrap();
    for (file, content) in [
        ("__manifest__.py", "{'name': 'ws_r', 'depends': ['base']}\n"),
        ("__init__.py", "from . import a\nfrom . import b\n"),
        ("a.py", A), ("b.py", B),
    ] {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let a = FileMgr::pathname2uri(&module.join("a.py").sanitize());
    let b = FileMgr::pathname2uri(&module.join("b.py").sanitize());
    for (uri, text) in [(&a, A), (&b, B)] {
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!(text) },
        });
    }
    let mut version = 1;
    let mut change = |session: &mut SessionInfo, uri: &lsp_types::Uri, text: String| {
        version += 1;
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text }],
        });
    };
    let in_a = |found: &[(String, u32, u32, u32, u32)], line: u32| found.iter().filter(|hit| hit.0 == "a.py" && hit.1 == line).count();

    let start = same_with_index(&mut session, &a, "at start");
    assert!(!session.sync_odoo.symbol_table.reference_index.is_empty(), "the search made an index");
    // the name, the index around it, the iterable of a `for` (that the validation does not evaluate)
    assert_eq!(in_a(&start, 8), 2, "{start:?}");
    assert_eq!(in_a(&start, 10), 2, "{start:?}");
    // `x_a` is no field yet
    assert_eq!(in_a(&start, 9), 0, "{start:?}");
    // a call that gives a record of the model or its name: one reference, of the call
    assert_eq!(in_a(&start, 15), 1, "{start:?}");

    // the file itself
    let edited = A.replace("        return first, late\n", "        more = self.env['ws.ref.a'].search([])\n        return first, late\n");
    assert_ne!(edited, A);
    change(&mut session, &a, edited.clone());
    let after_edit = same_with_index(&mut session, &a, "the file edited");
    assert_eq!(after_edit.len(), start.len() + 2, "{after_edit:?}");

    // what it depends on: the field appears in the other file, `...x_a.sudo()` now gives a record of the model
    let resets = session.sync_odoo.symbol_table.reference_index_resets;
    change(&mut session, &b, B.replace("    name = fields.Char()\n", "    name = fields.Char()\n    x_a = fields.Many2one('ws.ref.a')\n"));
    assert!(session.sync_odoo.symbol_table.reference_index_resets > resets, "the edit dropped the index of what depends on it");
    let after_dependency = same_with_index(&mut session, &a, "the dependency edited");
    assert!(in_a(&after_dependency, 9) > 0, "{after_dependency:?}");

    // and back
    change(&mut session, &b, S!(B));
    assert_eq!(same_with_index(&mut session, &a, "the dependency restored"), after_edit);
    change(&mut session, &a, S!(A));
    assert_eq!(same_with_index(&mut session, &a, "the file restored"), start);
}
