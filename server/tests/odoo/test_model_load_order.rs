//! The classes of a model come in the order Odoo builds it (`Model::classes_in_load_order`): the class
//! that declares the model, then its extensions by the load order of their modules. Definition,
//! implementation and hover of a model name follow it.

use std::fs;
use std::path::Path;

use assert_fs::TempDir;
use lsp_types::{DidOpenTextDocumentParams, Position, TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams};
use odoo_ls_server::core::config::ConfigKey;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::features::hierarchy::HierarchyFeature;
use odoo_ls_server::utils::PathSanitizer;
use odoo_ls_server::S;

const MAIN: &str = "from odoo import models


class Order(models.Model):
    _name = 'ws.load.order'
    _description = 'order'
";

const EXTENSION: &str = "from odoo import models


class Order(models.Model):
    _inherit = 'ws.load.order'
";

/// (module, depends): by name alone `ws_lo_a_last` would be first, and the declaring module last
const MODULES: [(&str, &str); 5] = [
    ("ws_lo_z_main", "'base'"),
    ("ws_lo_m_ext", "'ws_lo_z_main'"),
    ("ws_lo_y_ext", "'ws_lo_z_main'"),
    ("ws_lo_a_last", "'ws_lo_y_ext'"),
    ("ws_lo_user", "'ws_lo_m_ext', 'ws_lo_a_last'"),
];
const EXPECTED: [&str; 5] = ["ws_lo_z_main", "ws_lo_m_ext", "ws_lo_y_ext", "ws_lo_a_last", "ws_lo_user"];

fn modules_of<'a>(uris: impl Iterator<Item = &'a str>) -> Vec<String> {
    uris.map(|uri| uri.rsplit('/').nth(1).unwrap().to_string()).collect()
}

#[test]
fn test_model_classes_in_load_order() {
    let temp = TempDir::new().unwrap();
    let ws = fs::canonicalize(temp.path()).unwrap();
    for (module, depends) in MODULES {
        let dir = ws.join(module);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("__manifest__.py"), format!("{{'name': '{module}', 'depends': [{depends}]}}\n")).unwrap();
        fs::write(dir.join("__init__.py"), "from . import order\n").unwrap();
        fs::write(dir.join("order.py"), if module == "ws_lo_z_main" { MAIN } else { EXTENSION }).unwrap();
    }
    let (mut odoo, mut config) = crate::common::setup_server(true);
    config.set_string_list(ConfigKey::AddonsPaths, [ws.sanitize()]);
    odoo.file_mgr.add_workspace_folder(S!("ws"), FileMgr::pathname2uri(&ws.sanitize()));
    let mut session = crate::common::create_init_session(&mut odoo, config);
    let path = ws.join("ws_lo_user").join("order.py").sanitize();
    let uri = FileMgr::pathname2uri(&path);
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: S!("python"), version: 1, text: S!(EXTENSION) },
    });
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).expect("the file");
    let file_info = session.file_mgr().get_file_info(&path).expect("the file info");
    // on `ws.load.order` of `_inherit`
    let (line, character) = (4, 18);

    let definitions = crate::common::get_definition_locs(&mut session, file_symbol, file_info, line, character);
    let found = modules_of(definitions.iter().map(|link| link.target_uri.as_str()));
    // the class the cursor is in is no target of its own `_inherit`
    let expected: Vec<&str> = EXPECTED.iter().copied().filter(|module| found.iter().any(|f| f == module)).collect();
    assert_eq!(found, expected, "definition");
    assert_eq!(found.first().map(String::as_str), Some("ws_lo_z_main"), "definition starts at the declaring class");
    assert!(found.len() >= 4, "{found:?}");

    let Some(lsp_types::GotoDefinitionResponse::Array(locations)) = HierarchyFeature::implementation(&mut session, lsp_types::request::GotoImplementationParams {
        text_document_position_params: TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri }, position: Position { line, character } },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }) else { panic!("implementations") };
    assert_eq!(modules_of(locations.iter().map(|location| location.uri.as_str())), EXPECTED, "implementation");

    let hover = crate::common::get_hover_markdown(&mut session, file_symbol, file_info, line, character).expect("hover");
    let lines: Vec<&str> = hover.lines().filter(|l| l.contains("/order.py:")).collect();
    assert_eq!(lines.len(), 5, "{hover}");
    for (index, (line, module)) in lines.iter().zip(EXPECTED).enumerate() {
        let class_line = 4;
        assert!(line.starts_with(&format!("{}. {module}: [{module}/order.py:{class_line}](", index + 1)), "{line}");
        assert!(line.contains(&format!("/{module}/order.py#L{class_line})")), "{line}");
    }
    assert!(hover.find("Classes, in load order:").unwrap() < hover.find("/order.py:").unwrap(), "{hover}");
}
