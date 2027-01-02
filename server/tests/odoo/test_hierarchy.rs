use std::path::Path;

use lsp_types::{Position, TextDocumentIdentifier, TextDocumentPositionParams};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::features::hierarchy::HierarchyFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

fn file(module: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons").join(module).join("models/base_test_models.py").sanitize()
}

fn at(session: &mut SessionInfo, path: &str, needle: &str, delta: u32) -> TextDocumentPositionParams {
    let _ = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path));
    let content = std::fs::read_to_string(path).unwrap();
    let line = content.lines().position(|l| l.contains(needle)).unwrap();
    let character = content.lines().nth(line).unwrap().find(needle).unwrap() as u32 + delta;
    TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) }, position: Position { line: line as u32, character } }
}

/// The overrides of a method in the classes of its model, the extensions of a model.
pub fn test_implementation_and_type_hierarchy(mut session: SessionInfo) {
    let m1 = file("module_1");
    let position = at(&mut session, &m1, "def _compute_something", 5);
    let Some(lsp_types::GotoDefinitionResponse::Array(locations)) = HierarchyFeature::implementation(&mut session, lsp_types::request::GotoImplementationParams {
        text_document_position_params: position,
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }) else { panic!("implementations") };
    let found: Vec<(String, u32)> = locations.iter().map(|l| (l.uri.to_string().split("/addons/").nth(1).unwrap().to_string(), l.range.start.line)).collect();
    assert!(found.contains(&("module_1/models/base_test_models.py".to_string(), 30)), "{found:?}");
    assert!(found.contains(&("module_2/models/base_test_models.py".to_string(), 9)), "{found:?}");

    let class_position = at(&mut session, &m1, "class BaseTestModel", 7);
    let items = HierarchyFeature::prepare_type_hierarchy(&mut session, lsp_types::TypeHierarchyPrepareParams {
        text_document_position_params: class_position,
        work_done_progress_params: Default::default(),
    }).expect("the class");
    assert_eq!(items[0].detail.as_deref(), Some("pygls.tests.base_test_model"));
    let subtypes = HierarchyFeature::subtypes(&mut session, lsp_types::TypeHierarchySubtypesParams {
        item: items[0].clone(), work_done_progress_params: Default::default(), partial_result_params: Default::default(),
    }).unwrap();
    assert!(subtypes.iter().any(|item| item.uri.to_string().ends_with("module_2/models/base_test_models.py")), "the extension of module_2: {subtypes:?}");
    let supertypes = HierarchyFeature::supertypes(&mut session, lsp_types::TypeHierarchySupertypesParams {
        item: items[0].clone(), work_done_progress_params: Default::default(), partial_result_params: Default::default(),
    }).unwrap();
    assert!(supertypes.iter().any(|item| item.name == "Model"), "models.Model: {supertypes:?}");
}

/// The callers and the callees of a method.
pub fn test_call_hierarchy(mut session: SessionInfo) {
    let m2 = file("module_2");
    let method_position = at(&mut session, &m2, "def _compute_something", 5);
    let items = HierarchyFeature::prepare_call_hierarchy(&mut session, lsp_types::CallHierarchyPrepareParams {
        text_document_position_params: method_position,
        work_done_progress_params: Default::default(),
    }).expect("the method");
    let outgoing = HierarchyFeature::outgoing_calls(&mut session, lsp_types::CallHierarchyOutgoingCallsParams {
        item: items[0].clone(), work_done_progress_params: Default::default(), partial_result_params: Default::default(),
    }).unwrap();
    let callee = outgoing.iter().find(|call| call.to.name == "_compute_something").expect("super()._compute_something()");
    assert!(callee.to.uri.to_string().ends_with("module_1/models/base_test_models.py"), "{outgoing:?}");
    let incoming = HierarchyFeature::incoming_calls(&mut session, lsp_types::CallHierarchyIncomingCallsParams {
        item: callee.to.clone(), work_done_progress_params: Default::default(), partial_result_params: Default::default(),
    }).unwrap();
    assert!(incoming.iter().any(|call| call.from.uri.to_string().ends_with("module_2/models/base_test_models.py") && call.from.name == "_compute_something"), "{incoming:?}");
}

/// A method that a button of a view calls: the place in the XML is in no function, and is no caller.
pub fn test_incoming_calls_of_button_method(mut session: SessionInfo) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_xml_lsp/models/view_cases.py").sanitize();
    let position = at(&mut session, &path, "def mixgo", 4);
    let uri = position.text_document.uri.clone();
    let file = odoo_ls_server::features::lsp_requests::opened_file(&mut session, &uri).expect("the file");
    let references = odoo_ls_server::features::references::ReferenceFeature::get_references(
        &mut session, file.symbol.unwrap(), file.info, position.position.line, position.position.character).unwrap();
    assert!(references.iter().any(|place| place.uri.to_string().ends_with("xml_lsp_view_cases.xml")), "the button: {references:?}");
    let items = HierarchyFeature::prepare_call_hierarchy(&mut session, lsp_types::CallHierarchyPrepareParams {
        text_document_position_params: position,
        work_done_progress_params: Default::default(),
    }).expect("the method");
    let incoming = HierarchyFeature::incoming_calls(&mut session, lsp_types::CallHierarchyIncomingCallsParams {
        item: items[0].clone(), work_done_progress_params: Default::default(), partial_result_params: Default::default(),
    }).expect("an answer");
    assert!(incoming.iter().all(|call| call.from.uri.to_string().ends_with(".py")), "{incoming:?}");
}

/// The type of a variable after its name when the value does not show it.
pub fn test_inlay_hints(mut session: SessionInfo) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/addons/module_1/models/env_ref_probe.py").sanitize();
    let _ = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path));
    let content = std::fs::read_to_string(&path).unwrap();
    let lines = content.lines().count() as u32;
    let hints = odoo_ls_server::features::inlay_hints::InlayHintFeature::get(&mut session, lsp_types::InlayHintParams {
        text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&path) },
        range: lsp_types::Range { start: Position { line: 0, character: 0 }, end: Position { line: lines, character: 0 } },
        work_done_progress_params: Default::default(),
    }).expect("hints");
    let at = |needle: &str| -> Option<String> {
        let line = content.lines().position(|l| l.contains(needle))? as u32;
        hints.iter().find(|h| h.position.line == line).map(|h| match &h.label { lsp_types::InlayHintLabel::String(s) => s.clone(), _ => String::new() })
    };
    assert_eq!(at("companies = self.env").as_deref(), Some(": res.company"));
    assert_eq!(at("currencies = self.env").as_deref(), Some(": res.currency"));
    assert_eq!(at("on_instance = self.name").as_deref(), Some(": str"));
}

/// A lens above a method of a model that other classes of the model define too.
pub fn test_code_lens(mut session: SessionInfo) {
    let path = file("module_1");
    let _ = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path));
    let lenses = odoo_ls_server::features::code_lens::CodeLensFeature::get(&mut session, lsp_types::CodeLensParams {
        text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&path) },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).expect("lenses");
    let content = std::fs::read_to_string(&path).unwrap();
    let line = content.lines().position(|l| l.contains("def _compute_something")).unwrap() as u32;
    let lens = lenses.iter().find(|l| l.range.start.line == line).expect("a lens on _compute_something");
    assert_eq!(lens.command.as_ref().unwrap().title, "1 other definition in the model");
    let unique = content.lines().position(|l| l.contains("def get_constant")).unwrap() as u32;
    assert!(!lenses.iter().any(|l| l.range.start.line == unique), "get_constant is defined once");
}
