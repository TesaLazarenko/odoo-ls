use std::path::Path;

use lsp_types::{CodeActionContext, CodeActionOrCommand, CodeActionParams, NumberOrString, TextDocumentIdentifier};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::features::code_action::CodeActionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common;

fn actions_for(session: &mut SessionInfo, path: &str, line: u32, code: &str) -> Vec<lsp_types::CodeAction> {
    let _ = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path));
    let diagnostics = common::get_diagnostics_for_path(session, path);
    let diagnostic = diagnostics.into_iter()
        .find(|d| d.range.start.line == line && d.code == Some(NumberOrString::String(code.to_string())))
        .unwrap_or_else(|| panic!("{code} on line {line}"));
    let result = CodeActionFeature::get(session, CodeActionParams {
        text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
        range: diagnostic.range,
        context: CodeActionContext { diagnostics: vec![diagnostic], only: None, trigger_kind: None },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).unwrap_or_default();
    result.into_iter().filter_map(|a| match a { CodeActionOrCommand::CodeAction(a) => Some(a), _ => None }).collect()
}

/// A field name with a typo in a domain: the closest field of the model.
pub fn test_code_action_typo(mut session: SessionInfo) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_1/models/diagnostics.py").sanitize();
    let content = std::fs::read_to_string(&path).unwrap();
    let line = content.lines().position(|l| l.contains("\"int_fild\"")).unwrap() as u32;
    let actions = actions_for(&mut session, &path, line, "OLS03011");
    let titles: Vec<&str> = actions.iter().map(|a| a.title.as_str()).collect();
    assert!(titles.contains(&"Replace 'int_fild' by 'int_field'"), "{titles:?}");
    let action = actions.iter().find(|a| a.title == "Replace 'int_fild' by 'int_field'").unwrap();
    let edit = action.edit.as_ref().unwrap().changes.as_ref().unwrap().values().next().unwrap()[0].clone();
    let text_line = content.lines().nth(line as usize).unwrap();
    assert_eq!(&text_line[edit.range.start.character as usize..edit.range.end.character as usize], "int_fild");
}

/// An XML id of a module outside the dependencies: add it to `depends`.
pub fn test_code_action_add_dependency(mut session: SessionInfo) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_for_diagnostics/models/bike_parts_wheel.py").sanitize();
    let content = std::fs::read_to_string(&path).unwrap();
    let line = content.lines().position(|l| l.contains("self.env.ref('module_1.xml_test_model') # OLS05078")).unwrap() as u32;
    let actions = actions_for(&mut session, &path, line, "OLS05078");
    let action = actions.iter().find(|a| a.title == "Add 'module_1' to the dependencies of 'module_for_diagnostics'").unwrap_or_else(|| panic!("{actions:?}"));
    let (uri, edits) = action.edit.as_ref().unwrap().changes.as_ref().unwrap().iter().next().unwrap();
    assert!(uri.to_string().ends_with("module_for_diagnostics/__manifest__.py"));
    assert_eq!(edits[0].new_text, "'module_1'");
    let manifest = std::fs::read_to_string(FileMgr::uri2pathname(uri.as_str())).unwrap();
    let manifest_line = manifest.lines().nth(edits[0].range.start.line as usize).unwrap();
    assert!(manifest_line[..edits[0].range.start.character as usize].ends_with("'depends' : ["), "{manifest_line}");
}
