//! A class with an f-string `_name` makes the models of its literal prefix unknown to the server, not reported: only a
//! model class, and only as long as it is there.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{DidChangeTextDocumentParams, DidOpenTextDocumentParams, NumberOrString, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

const LOOP: &str = "from odoo import models


for name in ('a', 'b'):
    class Loop(models.Model):
        _name = f'ws_p.{name}'
        _description = 'Loop'
";
const PLAIN: &str = "class Base:
    pass


class Plain(Base):
    _name = f'ws_plain.{__name__}'
";
const USER: &str = "from odoo import models


class User(models.Model):
    _name = 'ws_user'
    _description = 'User'

    def use(self):
        self.env['ws_p.a']
        self.env['ws_plain.a']
";

fn unknown_models(session: &SessionInfo, file: &Path) -> Vec<u32> {
    let info = session.file_mgr().get_file_info(&file.sanitize()).expect("the file is read");
    let (_, diagnostics, _) = FileInfo::lsp_diagnostics(session, info).unwrap();
    let mut lines: Vec<u32> = diagnostics.into_iter()
        .filter(|d| d.code == Some(NumberOrString::String(S!("OLS03002"))))
        .map(|d| d.range.start.line + 1)
        .collect();
    lines.sort();
    lines
}

#[test]
fn test_prefix_after_an_edit() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_p");
    fs::create_dir_all(&module).unwrap();
    for (file, content) in [
        ("__manifest__.py", "{'name': 'ws_p', 'depends': ['base']}\n"),
        ("__init__.py", "from . import user\nfrom . import loop\nfrom . import plain\n"),
        ("loop.py", LOOP), ("plain.py", PLAIN), ("user.py", USER),
    ] {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let user = module.join("user.py");
    assert_eq!(unknown_models(&session, &user), [10], "at start: a plain class declares no model");

    let mut version = 1;
    let mut change = |session: &mut SessionInfo, file: &str, text: &str| {
        let uri = FileMgr::pathname2uri(&module.join(file).sanitize());
        version += 1;
        Odoo::handle_did_open(session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version, text: fs::read_to_string(module.join(file)).unwrap() },
        });
        version += 1;
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri, version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: S!(text) }],
        });
    };
    change(&mut session, "loop.py", &format!("{LOOP}# edited\n"));
    change(&mut session, "user.py", &format!("{USER}# edited\n"));
    assert_eq!(unknown_models(&session, &user), [10], "a comment added");

    change(&mut session, "loop.py", "from odoo import models\n");
    change(&mut session, "user.py", &format!("{USER}# edited again\n"));
    assert_eq!(unknown_models(&session, &user), [9, 10], "the class is removed");

    change(&mut session, "loop.py", LOOP);
    change(&mut session, "user.py", USER);
    assert_eq!(unknown_models(&session, &user), [10], "the class is back");
}
