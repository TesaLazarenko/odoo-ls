//! The XML ids of a file the code loads itself (`convert_file`) follow the code and the file.

use std::fs;

use assert_fs::TempDir;
use lsp_types::{CreateFilesParams, DeleteFilesParams, DidChangeTextDocumentParams, DidOpenTextDocumentParams, FileCreate, FileDelete, TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

const CONVERTS: &str = "from odoo.tools.convert import convert_file\n\n\ndef load(env):\n    convert_file(env, 'ws_mod', 'scenario.xml', None, mode='init')\n";

fn scenario(ids: &[&str]) -> String {
    let records: String = ids.iter().map(|id| format!("<record id=\"{id}\" model=\"res.partner\"><field name=\"name\">x</field></record>")).collect();
    format!("<odoo>{records}</odoo>\n")
}

#[test]
fn test_converted_xml_ids() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let module = root.join("ws_mod");
    fs::create_dir_all(&module).unwrap();
    let file = |name: &str| module.join(name).sanitize();
    for (name, text) in [
        ("__manifest__.py", S!("{'name': 'ws_mod', 'depends': ['base']}\n")),
        ("__init__.py", S!("from . import conv\nfrom . import uses\n")),
        ("conv.py", S!("def load(env):\n    pass\n")),
        ("uses.py", S!("from odoo import models\n\n\nclass M(models.Model):\n    _name = 'ws.model'\n    _description = 'x'\n\n    def f(self):\n        self.env.ref('ws_mod.first')\n        self.env.ref('ws_mod.second')\n")),
        ("scenario.xml", scenario(&["first"])),
    ] {
        fs::write(file(name), text).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let unknown = |session: &SessionInfo| -> Vec<u32> {
        let info = session.file_mgr().get_file_info(&file("uses.py")).expect("uses.py is known");
        let (_, diagnostics, _) = FileInfo::lsp_diagnostics(session, info).unwrap();
        let mut lines: Vec<u32> = diagnostics.iter().filter(|d| d.code == Some(lsp_types::NumberOrString::String(S!("OLS05001")))).map(|d| d.range.start.line + 1).collect();
        lines.sort();
        lines
    };
    let open = |session: &mut SessionInfo, name: &str| {
        Odoo::handle_did_open(session, DidOpenTextDocumentParams { text_document: TextDocumentItem {
            uri: FileMgr::pathname2uri(&file(name)), language_id: S!("python"), version: 1, text: fs::read_to_string(file(name)).unwrap() } });
        BuildScheduler::process_rebuilds(session, false);
    };
    let edit = |session: &mut SessionInfo, name: &str, version: i32, text: &str| {
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&file(name)), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: S!(text) }],
        });
        BuildScheduler::process_rebuilds(session, false);
    };
    assert_eq!(unknown(&session), [9, 10]);
    open(&mut session, "conv.py");
    edit(&mut session, "conv.py", 2, CONVERTS);
    assert_eq!(unknown(&session), [10], "the code loads the file");
    open(&mut session, "scenario.xml");
    edit(&mut session, "scenario.xml", 2, &scenario(&["first", "second"]));
    assert_eq!(unknown(&session), [0; 0], "an id is added to the file");
    // an id that goes is unknown for what is validated again
    let revalidate = |session: &mut SessionInfo, version: i32| {
        let text = fs::read_to_string(file("uses.py")).unwrap();
        edit(session, "uses.py", version, &format!("{text}# {version}\n"));
    };
    edit(&mut session, "scenario.xml", 3, &scenario(&["second"]));
    open(&mut session, "uses.py");
    revalidate(&mut session, 2);
    assert_eq!(unknown(&session), [9], "an id is gone from the file");
    edit(&mut session, "conv.py", 3, "def load(env):\n    pass\n");
    revalidate(&mut session, 3);
    assert_eq!(unknown(&session), [9, 10], "the code loads the file no more");
    // a file that appears, and goes away
    edit(&mut session, "conv.py", 4, &CONVERTS.replace("scenario.xml", "late.xml"));
    fs::write(file("late.xml"), scenario(&["first", "second"])).unwrap();
    let uri = FileMgr::pathname2uri(&file("late.xml")).to_string();
    Odoo::handle_did_create(&mut session, CreateFilesParams { files: vec![FileCreate { uri: uri.clone() }] });
    assert_eq!(unknown(&session), [0; 0], "the file appears");
    fs::remove_file(file("late.xml")).unwrap();
    Odoo::handle_did_delete(&mut session, DeleteFilesParams { files: vec![FileDelete { uri }] });
    revalidate(&mut session, 4);
    assert_eq!(unknown(&session), [9, 10], "the file is gone");
    // a CSV file, through a helper
    fs::write(file("res.partner.csv"), "id,name\nfirst,x\nws_mod.second,y\n").unwrap();
    edit(&mut session, "conv.py", 5, "from odoo import tools\n\n\ndef load(env, module, names):\n    for name in names:\n        tools.convert_file(env, module, name, {}, 'init')\n\n\ndef run(env):\n    load(env, 'ws_mod', ['res.partner.csv'])\n");
    revalidate(&mut session, 5);
    assert_eq!(unknown(&session), [0; 0], "the ids of a CSV file");
    // the CSV file changes, also in the editor without being saved
    open(&mut session, "res.partner.csv");
    edit(&mut session, "res.partner.csv", 2, "id,name\nfirst,x\n");
    revalidate(&mut session, 6);
    assert_eq!(unknown(&session), [10], "an id of the CSV file is gone");
    Odoo::handle_did_close(&mut session, lsp_types::DidCloseTextDocumentParams {
        text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(&file("res.partner.csv")) } });
    BuildScheduler::process_rebuilds(&mut session, false);
    assert_eq!(unknown(&session), [0; 0], "the edit was not saved");
}

/// E5: a file that no longer imports the code which loads an XML file does not keep that file's ids known.
#[test]
fn test_converted_xml_ids_after_the_import_goes() {
    let temp = TempDir::new().unwrap();
    let root = fs::canonicalize(temp.path()).unwrap();
    let module = root.join("ws_mod");
    fs::create_dir_all(&module).unwrap();
    let file = |name: &str| module.join(name).sanitize();
    let uses = "from odoo import models\n\n\nclass M(models.Model):\n    _name = 'ws.model'\n    _description = 'x'\n\n    def f(self):\n        self.env.ref('ws_mod.first')\n        self.env.ref('ws_mod.zzz')\n";
    for (name, text) in [
        ("__manifest__.py", S!("{'name': 'ws_mod', 'depends': ['base'], 'data': []}\n")),
        ("__init__.py", S!("from . import conv\nfrom . import uses\n")),
        ("conv.py", CONVERTS.to_string()),
        ("uses.py", S!(uses)),
        ("scenario.xml", scenario(&["first"])),
    ] {
        fs::write(file(name), text).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [root.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&root.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let unknown = |session: &SessionInfo| -> Vec<u32> {
        let info = session.file_mgr().get_file_info(&file("uses.py")).expect("uses.py is known");
        let (_, diagnostics, _) = FileInfo::lsp_diagnostics(session, info).unwrap();
        let mut lines: Vec<u32> = diagnostics.iter().filter(|d| d.code == Some(lsp_types::NumberOrString::String(S!("OLS05001")))).map(|d| d.range.start.line + 1).collect();
        lines.sort();
        lines
    };
    let open = |session: &mut SessionInfo, name: &str| {
        Odoo::handle_did_open(session, DidOpenTextDocumentParams { text_document: TextDocumentItem {
            uri: FileMgr::pathname2uri(&file(name)), language_id: S!("python"), version: 1, text: fs::read_to_string(file(name)).unwrap() } });
        BuildScheduler::process_rebuilds(session, false);
    };
    let edit = |session: &mut SessionInfo, name: &str, version: i32, text: &str| {
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&file(name)), version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: S!(text) }],
        });
        BuildScheduler::process_rebuilds(session, false);
    };
    assert_eq!(unknown(&session), [10], "conv.py loads scenario.xml: `first` is known");
    // conv.py is not imported any more (it stays on the disk and still calls convert_file)
    open(&mut session, "__init__.py");
    edit(&mut session, "__init__.py", 2, "from . import uses\n");
    open(&mut session, "uses.py");
    edit(&mut session, "uses.py", 2, &format!("{uses}# x\n"));
    assert_eq!(unknown(&session), [9, 10], "the ids of a file that is not imported are forgotten");
}
