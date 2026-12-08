use std::path::Path;

use lsp_types::{CodeActionContext, CodeActionOrCommand, CodeActionParams, NumberOrString, TextDocumentIdentifier};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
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

/// The diagnostics of a file, once: they are consumed from the messages of the server.
fn diagnostics_of(session: &mut SessionInfo, path: &str) -> Vec<lsp_types::Diagnostic> {
    let _ = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path));
    common::get_diagnostics_for_path(session, path)
}

/// The same, of `text` opened in the editor in place of the file.
fn diagnostics_of_text(session: &mut SessionInfo, path: &str, language: &str, text: String) -> Vec<lsp_types::Diagnostic> {
    let _ = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path));
    let _ = common::get_diagnostics_for_path(session, path);
    let text_document = lsp_types::TextDocumentItem { uri: FileMgr::pathname2uri(path), language_id: language.to_string(), version: 1, text };
    Odoo::handle_did_open(session, lsp_types::DidOpenTextDocumentParams { text_document });
    BuildScheduler::process_rebuilds(session, false);
    common::get_diagnostics_for_path(session, path)
}

fn titles_of(session: &mut SessionInfo, path: &str, diagnostics: &[lsp_types::Diagnostic], line: u32, code: &str) -> Vec<(String, lsp_types::TextEdit)> {
    let diagnostic = diagnostics.iter()
        .find(|d| d.range.start.line == line && d.code == Some(NumberOrString::String(code.to_string())))
        .unwrap_or_else(|| panic!("{code} on line {line}: {diagnostics:?}")).clone();
    let result = CodeActionFeature::get(session, CodeActionParams {
        text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
        range: diagnostic.range,
        context: CodeActionContext { diagnostics: vec![diagnostic], only: None, trigger_kind: None },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).unwrap_or_default();
    result.into_iter().filter_map(|a| match a {
        CodeActionOrCommand::CodeAction(a) => {
            let edit = a.edit?.changes?.into_values().next()?.into_iter().next()?;
            Some((a.title, edit))
        },
        _ => None,
    }).collect()
}

fn line_of(content: &str, needle: &str) -> u32 {
    content.lines().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle}")) as u32
}

fn addon(file: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons").join(file).sanitize()
}

/// A model of a module outside the dependencies, inherited, as a comodel or in a record: add the module.
pub fn test_code_action_dependency_of_models(mut session: SessionInfo) {
    let path = addon("module_1/models/diagnostics.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let diagnostics = diagnostics_of(&mut session, &path);
    for (needle, code) in [("# OLS03004", "OLS03004"), ("test_models_wrong_dep = ", "OLS03015")] {
        let actions = titles_of(&mut session, &path, &diagnostics, line_of(&content, needle), code);
        assert!(actions.iter().any(|(title, _)| title == "Add 'module_2' to the dependencies of 'module_1'"), "{code}: {actions:?}");
    }
    let path = addon("module_for_diagnostics/data/bikes.xml");
    let content = std::fs::read_to_string(&path).unwrap();
    // a data file publishes its diagnostics when it is validated: opened with one more line
    let diagnostics = diagnostics_of_text(&mut session, &path, "xml", format!("{content}\n"));
    let actions = titles_of(&mut session, &path, &diagnostics, line_of(&content, r#"model="module_2.empty_model"/>"#), "OLS05055");
    assert!(actions.iter().any(|(title, _)| title == "Add 'module_2' to the dependencies of 'module_for_diagnostics'"), "{actions:?}");
}

/// A comodel, an inverse field or a field of a record with a typo: the closest names, searched on the request.
pub fn test_code_action_closest_names(mut session: SessionInfo) {
    let path = addon("module_1/models/diagnostics.py");
    let content = std::fs::read_to_string(&path).unwrap()
        .replacen(r#"fields.Many2one("non.existent.model")"#, r#"fields.Many2one("pygls.tests.base_test_modl")"#, 1)
        .replacen(r#""pygls.tests.base_test_model", "test_int_vdsqcedfc")"#, r#""pygls.tests.base_test_model", "diagnostics_idd")"#, 1);
    let diagnostics = diagnostics_of_text(&mut session, &path, "python", content.clone());
    for (needle, code, name, by) in [
        ("base_test_modl", "OLS03016", "pygls.tests.base_test_modl", "pygls.tests.base_test_model"),
        ("diagnostics_idd", "OLS03021", "diagnostics_idd", "diagnostics_id"),
    ] {
        let line = line_of(&content, needle);
        let actions = titles_of(&mut session, &path, &diagnostics, line, code);
        let (_, edit) = actions.iter().find(|(title, _)| *title == format!("Replace '{name}' by '{by}'")).unwrap_or_else(|| panic!("{code}: {actions:?}"));
        let text_line = content.lines().nth(line as usize).unwrap();
        assert_eq!(&text_line[edit.range.start.character as usize..edit.range.end.character as usize], name);
    }
    let path = addon("module_for_diagnostics/data/bikes.xml");
    let content = std::fs::read_to_string(&path).unwrap()
        .replacen(r#"<field name="fine"/>"#, r#"<field name="wheel_idd"/>"#, 1)
        .replacen(r#"model="wrong.model"/>"#, r#"model="bikes.bikee"/>"#, 1);
    let diagnostics = diagnostics_of_text(&mut session, &path, "xml", content.clone());
    for (needle, code, name, by) in [
        (r#"<field name="wheel_idd"/>"#, "OLS05057", "wheel_idd", "wheel_id"),
        (r#"model="bikes.bikee"/>"#, "OLS05056", "bikes.bikee", "bikes.bike"),
    ] {
        let line = line_of(&content, needle);
        let actions = titles_of(&mut session, &path, &diagnostics, line, code);
        let (_, edit) = actions.iter().find(|(title, _)| *title == format!("Replace '{name}' by '{by}'")).unwrap_or_else(|| panic!("{code}: {actions:?}"));
        let text_line = content.lines().nth(line as usize).unwrap();
        assert_eq!(&text_line[edit.range.start.character as usize..edit.range.end.character as usize], name);
    }
}

/// The deprecated key `active` of a manifest: renamed between its quotes.
pub fn test_code_action_manifest_key(mut session: SessionInfo) {
    let path = addon("module_2/__manifest__.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let diagnostics = diagnostics_of(&mut session, &path);
    let line = line_of(&content, "# OLS03302");
    let actions = titles_of(&mut session, &path, &diagnostics, line, "OLS03302");
    let (_, edit) = actions.iter().find(|(title, _)| title == "Replace 'active' by 'auto_install'").unwrap_or_else(|| panic!("{actions:?}"));
    let text_line = content.lines().nth(line as usize).unwrap();
    assert_eq!(&text_line[edit.range.start.character as usize..edit.range.end.character as usize], "active");
    assert_eq!(edit.new_text, "auto_install");
}
