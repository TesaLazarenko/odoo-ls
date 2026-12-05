//! The type a parameter of an override takes from the overridden method follows the edits of the
//! file that declares it, also when it stops declaring one.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{DidChangeTextDocumentParams, DidOpenTextDocumentParams, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

const BASE: &str = "class Base:\n    def take(self, value: int, other: int = 0): ...\n";
const OVER: &str = "from .base import Base\n\n\nclass Over(Base):\n    def take(self, value, other=None):\n        return value, other\n";

/// The hovers of `value` and `other` in the `return` of the override.
fn hovers(session: &mut SessionInfo, file: &Path) -> [String; 2] {
    let path = file.sanitize();
    let file_info = session.file_mgr().get_file_info(&path).expect("the file is read");
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).expect("the file is loaded");
    ["value,", "other\n"].map(|word| {
        let line = OVER.lines().nth(5).unwrap();
        let character = line.find(word.trim_end()).unwrap() as u32 + 1;
        crate::common::get_hover_markdown(session, file_symbol, file_info, 5, character).unwrap_or_default()
    })
}

#[test]
fn test_inherited_parameters_after_an_edit() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_p");
    fs::create_dir_all(&module).unwrap();
    for (file, content) in [
        ("__manifest__.py", "{'name': 'ws_p', 'depends': ['base']}\n"),
        ("__init__.py", "from . import over\n"),
        ("base.py", BASE), ("over.py", OVER),
    ] {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let over = module.join("over.py");
    let base_uri = FileMgr::pathname2uri(&module.join("base.py").sanitize());
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: base_uri.clone(), language_id: S!("python"), version: 1, text: S!(BASE) },
    });

    let declared = S!(BASE);
    let cases = [
        (declared.clone() + "# edited\n", "value: int", "other: int"),
        (declared.replace("int", "str"), "value: str", "other: str"),
        // the default types `other` again, nothing types `value`
        (declared.replace(": int", ""), "value: Any", "other: None"),
        (declared.clone(), "value: int", "other: int"),
        (S!("class Base: ...\n"), "value: Any", "other: None"),
    ];
    let check = |session: &mut SessionInfo, value: &str, other: &str, what: &str| {
        let found = hovers(session, &over);
        assert!(found[0].contains(value) && found[1].contains(other), "{what}: expected `{value}` and `{other}`, got {found:?}");
    };
    check(&mut session, "value: int", "other: int", "at start");
    for (version, (text, value, other)) in cases.into_iter().enumerate() {
        Odoo::handle_did_change(&mut session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: base_uri.clone(), version: version as i32 + 2 },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.clone() }],
        });
        check(&mut session, value, other, &text);
    }
}
