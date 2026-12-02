//! Models unknown (or of a module not in the dependencies) in the `__init__.py` of a module or of a
//! package: diagnosed as in any file, and validated again once the model is declared. The server
//! panicked ("Not a FileKey"): the file of a class there is the module or the package itself.

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use lsp_types::{DidChangeTextDocumentParams, DidOpenTextDocumentParams, NumberOrString, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

fn write(root: &Path, file: &str, content: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

/// The same classes for each file, `name` making their models distinct.
fn classes(name: &str) -> String {
    format!("from odoo import fields, models


class C(models.Model):
    _name = 'ws.{name}'
    _description = 'c'

    late_id = fields.Many2one('ws.late')
    late_ids = fields.Many2many('ws.late')
    known_id = fields.Many2one('lib.x')
    manual_id = fields.Many2one('x_manual')
    partner_id = fields.Many2one('res.partner')

    def late(self):
        return self.env['ws.late']

    def known(self):
        return self.env['lib.x']

    def manual(self):
        return self.env['x_manual']


class D(models.Model):
    _name = 'ws.{name}.d'
    _description = 'd'
    _inherits = {{'ws.late': 'late_id'}}

    late_id = fields.Many2one('ws.late', required=True, ondelete='cascade')
")
}

/// The codes of the diagnostics of a file, with their lines.
fn diagnostics(session: &SessionInfo, file: &Path) -> Vec<(u32, String)> {
    let info = session.file_mgr().get_file_info(&file.sanitize()).expect("the file is read");
    let (_, diagnostics, _) = FileInfo::lsp_diagnostics(session, info).unwrap();
    let mut res: Vec<_> = diagnostics.into_iter().map(|d| match d.code {
        Some(NumberOrString::String(code)) => (d.range.start.line + 1, code),
        code => panic!("{code:?}"),
    }).collect();
    res.sort();
    res
}

#[test]
fn test_init_file_models() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let (lib, ws) = (root.join("lib"), root.join("ws"));
    write(&lib, "lib_x/__manifest__.py", "{'name': 'lib_x', 'depends': ['base']}\n");
    write(&lib, "lib_x/__init__.py", "from odoo import models\n\n\nclass X(models.Model):\n    _name = 'lib.x'\n    _description = 'x'\n");
    write(&ws, "ws_i/__manifest__.py", "{'name': 'ws_i', 'depends': ['base']}\n");
    write(&ws, "ws_i/__init__.py", &format!("{}\nfrom . import models, plain\n", classes("module")));
    write(&ws, "ws_i/models/__init__.py", &format!("{}\nfrom . import late\n", classes("package")));
    write(&ws, "ws_i/models/late.py", "from odoo import models\n");
    write(&ws, "ws_i/plain.py", &classes("file"));
    let plain = ws.join("ws_i").join("plain.py");
    let inits: [PathBuf; 2] = [ws.join("ws_i").join("__init__.py"), ws.join("ws_i").join("models").join("__init__.py")];
    let late = ws.join("ws_i").join("models").join("late.py");

    for scope in ["all", "dependencies"] {
        let (mut odoo, mut config) = crate::common::setup_server(true);
        config.set_string_list(ConfigKey::AddonsPaths, [lib.sanitize(), ws.sanitize()]);
        config.set_str(ConfigKey::ModulesScope, S!(scope));
        {
            let file_mgr = &mut odoo.file_mgr;
            let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
            file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
            file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
        }
        let mut session = crate::common::create_init_session(&mut odoo, config);
        let line = |needle: &str, nth: usize| classes("file").lines().enumerate().filter(|(_, l)| l.contains(needle)).nth(nth).unwrap().0 as u32 + 1;

        // lines after which the model is declared: the diagnostics of `lib.x` only
        let known = vec![(line("known_id", 0), S!("OLS03015")), (line("env['lib.x']", 0), S!("OLS03001"))];
        let mut unknown = known.clone();
        unknown.extend([
            (line("'ws.late'", 0), S!("OLS03016")), (line("'ws.late'", 1), S!("OLS03016")),
            (line("env['ws.late']", 0), S!("OLS03002")), (line("_inherits", 0), S!("OLS03002")),
            (line("'ws.late', required", 0), S!("OLS03016")),
        ]);
        unknown.sort();

        assert_eq!(diagnostics(&session, &plain), unknown, "{scope}: {}", plain.sanitize());
        for init in inits.iter() {
            assert_eq!(diagnostics(&session, init), unknown, "{scope}: {} as a file", init.sanitize());
        }

        // the model is declared: every file is validated again
        let uri = FileMgr::pathname2uri(&late.sanitize());
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: fs::read_to_string(&late).unwrap() },
        });
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri, version: 2 },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None,
                text: S!("from odoo import models\n\n\nclass Late(models.Model):\n    _name = 'ws.late'\n    _description = 'late'\n") }],
        });
        assert_eq!(diagnostics(&session, &plain), known, "{scope}: {} once the model is declared", plain.sanitize());
        for init in inits.iter() {
            assert_eq!(diagnostics(&session, init), known, "{scope}: {} once the model is declared", init.sanitize());
        }

        // typing in the `__init__.py` of a module
        let uri = FileMgr::pathname2uri(&inits[0].sanitize());
        let text = fs::read_to_string(&inits[0]).unwrap();
        Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: text.clone() },
        });
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri, version: 2 },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.replace("'res.partner'", "'res.part'") }],
        });
        let mut typed = known.clone();
        typed.push((line("partner_id", 0), S!("OLS03016")));
        typed.sort();
        assert_eq!(diagnostics(&session, &inits[0]), typed, "{scope}: an unknown model typed");
    }
}
