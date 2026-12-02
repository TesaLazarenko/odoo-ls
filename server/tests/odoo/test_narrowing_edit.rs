//! An `isinstance` check reads the bases of classes of other files: after an edit of one of them, the files that check
//! are diagnosed as before.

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

const BASE: &str = "class Animal:\n    def bark(self, a): ...\n";
const MIDDLE: &str = "from .base import Animal\n\n\nclass Middle(Animal): ...\n";
const OTHER: &str = "from .middle import Middle\n\n\nclass Dog(Middle):\n    def bark(self, a, b): ...\n\n\nclass Cat:\n    def bark(self, a, b, c): ...\n";
const USER: &str = "from .base import Animal
from .other import Cat, Dog


def kept(v: Dog | Cat):
    if isinstance(v, Animal):
        v.bark(1, 2)
        v.bark(1)  # error
    return v


def excluded(v: Dog | Cat):
    if isinstance(v, Animal):
        return None
    v.bark(1, 2, 3)
    v.bark(1, 2)  # error


class Holder:
    def __init__(self, pet: Dog | Cat):
        self.pet = pet

    def kept(self):
        if isinstance(self.pet, Animal):
            self.pet.bark(1, 2)
            self.pet.bark(1)  # error

    def excluded(self):
        if not isinstance(self.pet, Animal):
            self.pet.bark(1, 2, 3)
            self.pet.bark(1, 2)  # error


def get() -> Dog | Cat: ...


pet = get()
if isinstance(pet, Animal):
    pet.bark(1, 2)
    pet.bark(1)  # error
";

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
fn test_narrowing_after_an_edit() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    let module = ws.join("ws_n");
    fs::create_dir_all(&module).unwrap();
    for (file, content) in [
        ("__manifest__.py", "{'name': 'ws_n', 'depends': ['base']}\n"),
        // the user first: its dependencies are built for it
        ("__init__.py", "from . import user\n"),
        ("base.py", BASE), ("middle.py", MIDDLE), ("other.py", OTHER), ("user.py", USER),
    ] {
        fs::write(module.join(file), content).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let user = module.join("user.py");
    let expected: Vec<(u32, String)> = USER.lines().enumerate().filter(|(_, line)| line.ends_with("# error"))
        .map(|(line, _)| (line as u32 + 1, S!("OLS01007"))).collect();
    assert_eq!(diagnostics(&session, &user), expected, "at start");

    let change = |session: &mut SessionInfo, file: &str, version: i32, text: String| {
        let uri = FileMgr::pathname2uri(&module.join(file).sanitize());
        if version == 2 {
            Odoo::handle_did_open(session, DidOpenTextDocumentParams {
                text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: fs::read_to_string(module.join(file)).unwrap() },
            });
        }
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri, version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text }],
        });
    };
    for (file, content) in [("other.py", OTHER), ("middle.py", MIDDLE), ("base.py", BASE)] {
        change(&mut session, file, 2, format!("{content}# edited\n"));
        assert_eq!(diagnostics(&session, &user), expected, "a comment added in {file}");
    }
    // the base of the base changes: the checks see it
    change(&mut session, "middle.py", 3, S!("class Middle: ...\n"));
    let now = diagnostics(&session, &user);
    assert_ne!(now, expected, "Dog is no Animal anymore");
    change(&mut session, "middle.py", 4, S!(MIDDLE));
    assert_eq!(diagnostics(&session, &user), expected, "Dog is an Animal again");
}
