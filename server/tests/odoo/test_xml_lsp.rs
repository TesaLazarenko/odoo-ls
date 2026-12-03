//! Navigation, references, rename and completion in the XML data and views of `module_xml_lsp`,
//! and in the strings of its Python code that name fields and XML ids.

use std::path::{Path, PathBuf};

use lsp_types::{CompletionResponse, Location, PartialResultParams, Position, WorkDoneProgressParams};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::position_after;

fn module_file(relative: &str) -> String {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons").join("module_xml_lsp");
    for part in relative.split('/') {
        path = path.join(part);
    }
    path.sanitize()
}

/// The position of the `nth` occurrence (0-based) of `needle` in `content`, plus `delta` characters.
fn position_of(content: &str, needle: &str, nth: usize, delta: u32) -> Position {
    let start = content.match_indices(needle).nth(nth).unwrap_or_else(|| panic!("{needle:?} #{nth} not found")).0;
    let line = content[..start].matches('\n').count() as u32;
    let character = (start - content[..start].rfind('\n').map_or(0, |i| i + 1)) as u32;
    Position::new(line, character + delta)
}

fn completion_labels(session: &mut SessionInfo, path: &str, position: Position) -> Vec<String> {
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path)).expect("file symbol");
    let file_info = session.file_mgr().get_file_info(path).expect("file info");
    let items = match CompletionFeature::autocomplete(session, file_symbol, file_info, None, position.line, position.character) {
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
        None => vec![],
    };
    items.into_iter().map(|item| item.label).collect()
}

fn references(session: &mut SessionInfo, path: &str, position: Position) -> Vec<Location> {
    let params = lsp_types::ReferenceParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        context: lsp_types::ReferenceContext { include_declaration: true },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    };
    Odoo::handle_references(session, params).expect("references").unwrap_or_default()
}

/// `(file name, line, character)` of each location, sorted.
fn spots(locations: &[Location]) -> Vec<(String, u32, u32)> {
    let mut spots: Vec<_> = locations.iter()
        .map(|l| (l.uri.as_str().rsplit('/').next().unwrap().to_string(), l.range.start.line, l.range.start.character))
        .collect();
    spots.sort();
    spots
}

/// The module is valid Odoo: what the tests navigate is what Odoo loads.
pub fn test_xml_lsp_module_is_valid(mut session: SessionInfo) {
    let files: Vec<String> = ["models/xml_lsp_thing.py", "data/xml_lsp_data.xml", "data/ir.actions.server.csv", "views/xml_lsp_views.xml", "views/xml_lsp_templates.xml"]
        .iter().map(|f| module_file(f)).collect();
    let diagnostics = crate::common::get_diagnostics_for_paths(&mut session, &files);
    let found: Vec<String> = diagnostics.iter()
        .flat_map(|(path, diags)| diags.iter().map(move |d| format!("{}:{}: {:?} {}", path.rsplit('/').next().unwrap(), d.range.start.line + 1, d.code, d.message)))
        .collect();
    assert!(found.is_empty(), "the module has diagnostics: {found:#?}");
}

/// `(file name, line)` of the targets of go-to-definition at `position`, sorted.
fn definition_targets(session: &mut SessionInfo, path: &str, position: Position) -> Vec<(String, u32)> {
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path)).expect("file symbol");
    let file_info = session.file_mgr().get_file_info(path).expect("file info");
    let mut targets: Vec<_> = crate::common::get_definition_locs(session, file_symbol, file_info, position.line, position.character)
        .iter()
        .map(|l| (l.target_uri.as_str().rsplit('/').next().unwrap().to_string(), l.target_range.start.line))
        .collect();
    targets.sort();
    targets.dedup();
    targets
}

fn hover_xml(session: &mut SessionInfo, path: &str, position: Position) -> Option<String> {
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(path)).expect("file symbol");
    let file_info = session.file_mgr().get_file_info(path).expect("file info");
    crate::common::get_hover_xml_markdown(session, file_symbol, file_info, position.line, position.character)
}

/// The line of the first occurrence of `needle` in `content`.
fn line_of(content: &str, needle: &str) -> u32 {
    position_of(content, needle, 0, 0).line
}

/// A menu and a server template are XML ids like the records: `<menuitem parent>`, `<template
/// inherit_id>` and `t-call` lead to them, and their references hold these uses.
pub fn test_menuitem_and_template_ids(mut session: SessionInfo) {
    let views = module_file("views/xml_lsp_views.xml");
    let views_content = std::fs::read_to_string(&views).unwrap();
    let menu_root = line_of(&views_content, r#"<menuitem id="menu_root""#);
    for (needle, nth) in [(r#"parent="menu_root"#, 0), (r#"parent="module_xml_lsp.menu_root"#, 0), (r#"<menuitem id="menu_root"#, 0)] {
        let position = position_of(&views_content, needle, nth, needle.len() as u32 - 2);
        assert_eq!(definition_targets(&mut session, &views, position), vec![("xml_lsp_views.xml".to_string(), menu_root)], "definition of {needle}");
    }
    let hover = hover_xml(&mut session, &views, position_of(&views_content, r#"<menuitem id="menu_root"#, 0, 16)).unwrap_or_default();
    assert!(hover.contains("(XML menuitem) module_xml_lsp.menu_root"), "hover of a menu: {hover}");

    let templates = module_file("views/xml_lsp_templates.xml");
    let templates_content = std::fs::read_to_string(&templates).unwrap();
    let layout = line_of(&templates_content, r#"<template id="report_layout""#);
    let thing = line_of(&templates_content, r#"<template id="report_thing""#);
    for (needle, expected) in [
        (r#"t-call="module_xml_lsp.report_layout"#, layout),
        (r#"<t t-call="report_layout"#, layout),
        (r#"inherit_id="report_thing"#, thing),
        (r#"<template id="report_layout"#, layout),
    ] {
        let position = position_of(&templates_content, needle, 0, needle.len() as u32 - 2);
        assert_eq!(definition_targets(&mut session, &templates, position), vec![("xml_lsp_templates.xml".to_string(), expected)], "definition of {needle}");
    }

    let found = spots(&references(&mut session, &views, position_of(&views_content, r#"<menuitem id="menu_root"#, 0, 16)));
    let expected = value_spots("xml_lsp_views.xml", &views_content, &[r#"<menuitem id=""#, r#"parent=""#, r#"parent=""#], &[0, 0, 1]);
    assert_eq!(found, expected, "references of a menu");
    let found = spots(&references(&mut session, &templates, position_of(&templates_content, r#"<template id="report_layout"#, 0, 16)));
    let expected = value_spots("xml_lsp_templates.xml", &templates_content, &[r#"<template id=""#, r#"t-call=""#, r#"t-call=""#], &[0, 0, 1]);
    assert_eq!(found, expected, "references of a template");
}

/// The spots of the values of the attributes `prefixes[i]` (their `nth[i]` occurrence), sorted.
fn value_spots(file: &str, content: &str, prefixes: &[&str], nth: &[usize]) -> Vec<(String, u32, u32)> {
    let mut spots: Vec<_> = prefixes.iter().zip(nth).map(|(prefix, &n)| {
        let position = position_of(content, prefix, n, prefix.len() as u32);
        (file.to_string(), position.line, position.character)
    }).collect();
    spots.sort();
    spots
}

/// The texts of the files the rename at `position` changes, with its edits applied, by file name.
fn renamed_texts(session: &mut SessionInfo, path: &str, position: Position, new_name: &str) -> std::collections::BTreeMap<String, String> {
    use odoo_ls_server::features::rename::RenameFeature;
    let params = lsp_types::RenameParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        new_name: new_name.to_string(),
        work_done_progress_params: Default::default(),
    };
    let edit = RenameFeature::rename(session, params).expect("a rename");
    let mut texts = std::collections::BTreeMap::new();
    for (uri, mut edits) in edit.changes.unwrap_or_default() {
        let file_path = FileMgr::uri2pathname(uri.as_str());
        let content = std::fs::read_to_string(&file_path).unwrap();
        let mut lines: Vec<String> = content.split('\n').map(str::to_string).collect();
        // from the end, so the positions of the others stay valid (the edits are on one line each)
        edits.sort_by_key(|e| std::cmp::Reverse((e.range.start.line, e.range.start.character)));
        for edit in edits {
            assert_eq!(edit.range.start.line, edit.range.end.line, "an edit on one line");
            // the positions are in UTF-16 units, as the protocol counts them by default
            let line = &mut lines[edit.range.start.line as usize];
            let units: Vec<u16> = line.encode_utf16().collect();
            let (start, end) = (edit.range.start.character as usize, edit.range.end.character as usize);
            let new_units: Vec<u16> = units[..start].iter().copied().chain(edit.new_text.encode_utf16()).chain(units[end..].iter().copied()).collect();
            *line = String::from_utf16(&new_units).expect("an edit between characters");
        }
        texts.insert(file_path.rsplit('/').next().unwrap().to_string(), lines.join("\n"));
    }
    texts
}

/// A rename edits the name itself wherever it stands: after non-ASCII text (the positions are not counted in
/// characters), twice in one chain, on another line of its expression.
pub fn test_rename_positions(mut session: SessionInfo) {
    let path = module_file("models/rename_cases.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let texts = renamed_texts(&mut session, &path, position_of(&content, "code = fields", 0, 1), "ref_code");
    let text = &texts["rename_cases.py"];
    for line in ["ref_code = fields.Char()", "cyrillic = 'Сума' + self.ref_code", "emoji = '😀' + self.ref_code",
                 "chained = self.parent_id.parent_id.ref_code", "                  .ref_code)"] {
        assert!(text.contains(line), "{line:?} not in:\n{text}");
    }
    assert!(!text.contains(".code"), "the old name is left:\n{text}");
    let texts = renamed_texts(&mut session, &path, position_of(&content, "parent_id = fields", 0, 1), "owner_id");
    let text = &texts["rename_cases.py"];
    assert!(text.contains("chained = self.owner_id.owner_id.code") && text.contains("owner_id = fields.Many2one"), "{text}");
}

/// A rename of a field or a method in the views: of the model the element is on (a subview, an xpath into one, a
/// `groupby` are on the comodel), found through a mixin or `_inherits`, in files that name the model no other way.
pub fn test_rename_in_views(mut session: SessionInfo) {
    let models = module_file("models/view_cases.py");
    let content = std::fs::read_to_string(&models).unwrap();
    let views = std::fs::read_to_string(module_file("views/xml_lsp_view_cases.xml")).unwrap();
    let mut failures: Vec<String> = vec![];
    // (what is renamed, the new name, the lines of the views that change: line number and new text)
    let line = |needle: &str, nth: usize| views.split('\n').enumerate().filter(|(_, l)| l.contains(needle)).nth(nth)
        .unwrap_or_else(|| panic!("{needle:?} #{nth}")).0;
    type Case = (&'static str, u32, &'static str, Vec<(usize, String)>);
    let cases: Vec<Case> = vec![
        // the field of the owner: not the fields of the lines, in the subview or reached by an xpath, nor of the partner
        ("name = fields.Char()", 0, "title", vec![(line("<field name=\"name\"/>", 0), "<field name=\"title\"/>".into())]),
        // the field of the lines
        ("name = fields.Char()", 1, "label", vec![
            (line("<field name=\"name\"/>", 1), "<field name=\"label\"/>".into()),
            (line("<field name=\"name\"/>", 2), "<field name=\"label\"/>".into()),
            (line("//field[@name='line_ids']/list/field[@name='name']", 0), "<xpath expr=\"//field[@name='line_ids']/list/field[@name='label']\" position=\"after\">".into()),
        ]),
        ("lcode = fields", 0, "lref", vec![
            (line("<field name=\"lcode\" invisible", 0), "<field name=\"lref\" invisible=\"lref\"/>".into()),
            (line("<field name=\"lcode\"/>", 0), "<field name=\"lref\"/>".into()),
        ]),
        ("def lgo", 4, "lrun", vec![(line("<button name=\"lgo\"", 0), "<button name=\"lrun\" type=\"object\" string=\"Go\"/>".into())]),
        // members of a mixin, on a view of the model that inherits it
        ("mixf = fields", 0, "mixed", vec![
            (line("<button name=\"mixgo\"", 0), "<button name=\"mixgo\" type=\"object\" string=\"Mix\" invisible=\"mixed\"/>".into()),
            (line("<field name=\"mixf\"/>", 0), "<field name=\"mixed\"/>".into()),
            (line("//field[@name='mixf']", 0), "<xpath expr=\"//field[@name='mixed']\" position=\"attributes\">".into()),
        ]),
        ("def mixgo", 4, "mixrun", vec![(line("<button name=\"mixgo\"", 0), "<button name=\"mixrun\" type=\"object\" string=\"Mix\" invisible=\"mixf\"/>".into())]),
        // a field of the parent of `_inherits`, on a view of the child
        ("code = fields", 0, "ref_code", vec![
            (line("<field name=\"code\"/>", 0), "<field name=\"ref_code\"/>".into()),
            (line("<field name=\"code\"/>", 1), "<field name=\"ref_code\"/>".into()),
        ]),
    ];
    for (needle, delta, new_name, expected) in cases {
        let texts = renamed_texts(&mut session, &models, position_of(&content, needle, if needle == "name = fields.Char()" && new_name == "label" { 1 } else { 0 }, delta), new_name);
        let renamed = texts.get("xml_lsp_view_cases.xml").cloned().unwrap_or_else(|| views.clone());
        let changed: Vec<(usize, String)> = views.split('\n').zip(renamed.split('\n')).enumerate()
            .filter(|(_, (before, after))| before != after).map(|(n, (_, after))| (n, after.trim().to_string())).collect();
        if changed != expected {
            failures.push(format!("{new_name}:\n  expected {expected:?}\n  got      {changed:?}"));
        }
        if new_name == "ref_code" && !texts.get("xml_lsp_action_only.xml").is_some_and(|text| text.contains("[('ref_code', '=', 1)]")) {
            failures.push("ref_code: the domain of the action of a file naming the model by res_model only".to_string());
        }
    }
    // the model itself, in files that name it by `res_model` or `<function model>` only
    let texts = renamed_texts(&mut session, &models, position_of(&content, "'xml_lsp.owner'", 0, 3), "xml_lsp.holder");
    for (file, text) in [("xml_lsp_function.xml", "<function model=\"xml_lsp.holder\""), ("xml_lsp_action_only.xml", "<field name=\"res_model\">xml_lsp.holder</field>")] {
        if !texts.get(file).is_some_and(|renamed| renamed.contains(text)) {
            failures.push(format!("xml_lsp.holder: {file} is not updated"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// `ref('xml_id')` in an `eval` names an XML id: definition, references and rename see it.
pub fn test_eval_ref(mut session: SessionInfo) {
    let data = module_file("data/xml_lsp_data.xml");
    let content = std::fs::read_to_string(&data).unwrap();
    let group = line_of(&content, r#"<record id="group_xml_lsp""#);
    for (needle, nth) in [("ref('group_xml_lsp", 0), ("ref('module_xml_lsp.group_xml_lsp", 0)] {
        let position = position_of(&content, needle, nth, needle.len() as u32 - 1);
        assert_eq!(definition_targets(&mut session, &data, position), vec![("xml_lsp_data.xml".to_string(), group)], "definition of {needle}");
    }
    let base = definition_targets(&mut session, &data, position_of(&content, "ref('base.group_user", 0, 10));
    // the record of base, declared (and extended) in several of its files
    assert!(!base.is_empty() && base.iter().all(|(file, _)| file.ends_with(".xml") && file != "xml_lsp_data.xml"), "ref('base.group_user') leads to the group of base: {base:?}");
    let hover = hover_xml(&mut session, &data, position_of(&content, "ref('group_xml_lsp", 0, 7)).unwrap_or_default();
    assert!(hover.contains("module_xml_lsp.group_xml_lsp"), "hover of an eval ref: {hover}");

    let found = spots(&references(&mut session, &data, position_of(&content, r#"<record id="group_xml_lsp""#, 0, 14)));
    for expected in value_spots("xml_lsp_data.xml", &content, &["ref('", "ref('"], &[1, 2]) {
        assert!(found.contains(&expected), "the references of the group hold the eval ref {expected:?}: {found:?}");
    }

    let texts = renamed_texts(&mut session, &data, position_of(&content, r#"<record id="group_xml_lsp""#, 0, 14), "group_renamed");
    let renamed = &texts["xml_lsp_data.xml"];
    assert!(renamed.contains(r#"<record id="group_renamed""#), "{renamed}");
    assert!(renamed.contains("[(4, ref('group_renamed')), (4, ref('module_xml_lsp.group_renamed'))]"), "{renamed}");
    assert!(renamed.contains("ref('base.group_user')"), "{renamed}");
}

/// `groups` on any element, a list of groups: definition and hover of each, references of a group
/// in XML and in the Python strings naming it.
pub fn test_groups(mut session: SessionInfo) {
    let views = module_file("views/xml_lsp_views.xml");
    let content = std::fs::read_to_string(&views).unwrap();
    let data = module_file("data/xml_lsp_data.xml");
    let data_content = std::fs::read_to_string(&data).unwrap();
    let group = line_of(&data_content, r#"<record id="group_xml_lsp""#);
    let ours = vec![("xml_lsp_data.xml".to_string(), group)];
    // on a button, a field, a menu; alone, first or second of a list, negated
    for (needle, nth) in [
        (r#"groups="group_xml_lsp"#, 0),
        (r#"!module_xml_lsp.group_xml_lsp"#, 0),
        (r#"groups="module_xml_lsp.group_xml_lsp"#, 0),
        (r#"groups="group_xml_lsp"#, 1),
        (r#"base.group_user,module_xml_lsp.group_xml_lsp"#, 0),
    ] {
        let position = position_of(&content, needle, nth, needle.len() as u32 - 2);
        assert_eq!(definition_targets(&mut session, &views, position), ours, "definition of {needle} #{nth}");
    }
    let system = definition_targets(&mut session, &views, position_of(&content, r#"groups="base.group_system"#, 0, 12));
    assert!(!system.is_empty() && !system.contains(&ours[0]), "the first group of the list is base.group_system: {system:?}");
    let hover = hover_xml(&mut session, &views, position_of(&content, r#"!module_xml_lsp.group_xml_lsp"#, 0, 20)).unwrap_or_default();
    assert!(hover.contains("module_xml_lsp.group_xml_lsp") && !hover.contains("group_system"), "hover of the second group: {hover}");

    let python = module_file("models/xml_lsp_thing.py");
    let python_content = std::fs::read_to_string(&python).unwrap();
    let found = spots(&references(&mut session, &data, position_of(&data_content, r#"<record id="group_xml_lsp""#, 0, 14)));
    let mut expected = value_spots("xml_lsp_data.xml", &data_content, &[r#"<record id=""#, "ref('", "ref('"], &[0, 1, 2]);
    for (needle, nth) in [
        (r#"groups=""#, 0),
        (r#",!"#, 0),
        (r#"groups=""#, 2),
        (r#"groups=""#, 3),
        (r#"base.group_user,"#, 0),
    ] {
        let position = position_of(&content, needle, nth, needle.len() as u32);
        expected.push(("xml_lsp_views.xml".to_string(), position.line, position.character));
    }
    // the string literals, quotes included
    for needle in ["groups='", "has_group('"] {
        let position = position_of(&python_content, needle, 0, needle.len() as u32 - 1);
        expected.push(("xml_lsp_thing.py".to_string(), position.line, position.character));
    }
    expected.sort();
    assert_eq!(found, expected, "references of a group");
}

/// The strings of `mapped`, `filtered`, `sorted`, `grouped` and the field specs of `read_group`
/// and `_read_group` name fields of the model they are called on: definition, completion,
/// references (so rename).
pub fn test_recordset_method_strings(mut session: SessionInfo) {
    let path = module_file("models/xml_lsp_thing.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let file = "xml_lsp_thing.py".to_string();
    let line_qty = line_of(&content, "    qty = fields.Integer()");
    let line_name = position_of(&content, "    name = fields.Char()", 1, 0).line;
    let line_thing_id = line_of(&content, "    thing_id = fields.Many2one");
    let thing_total = line_of(&content, "    total = fields.Integer");
    let thing_partner = line_of(&content, "    partner_id = fields.Many2one");
    for (needle, nth, expected) in [
        ("mapped('qty", 0, line_qty),
        ("mapped('line_ids.name", 0, line_name),
        ("filtered('qty", 0, line_qty),
        ("sorted('qty", 0, line_qty),
        ("grouped('thing_id", 0, line_thing_id),
        ("read_group([], ['total", 0, thing_total),
        ("['partner_id", 0, thing_partner),
        ("_read_group([], ['partner_id", 0, thing_partner),
        ("['total", 1, thing_total),
        ("mapped('line_ids.qty", 0, line_qty),
    ] {
        let position = position_of(&content, needle, nth, needle.len() as u32 - 1);
        assert_eq!(definition_targets(&mut session, &path, position), vec![(file.clone(), expected)], "definition of {needle} #{nth}");
    }
    // `line_ids` of the path is a field of the model of `self`
    let position = position_of(&content, "mapped('line_ids.name", 0, 9);
    assert_eq!(definition_targets(&mut session, &path, position), vec![(file.clone(), line_of(&content, "    line_ids = fields"))]);
    // the aggregate is not a field
    let position = position_of(&content, "'total:sum", 0, 8);
    assert_eq!(definition_targets(&mut session, &path, position), vec![], "the aggregate of a spec");

    let labels = completion_labels(&mut session, &path, position_of(&content, "mapped('line_ids.q", 0, 18));
    assert!(labels.contains(&"qty".to_string()) && !labels.contains(&"name".to_string()), "completion of a path: {labels:?}");
    let labels = completion_labels(&mut session, &path, position_of(&content, "read_group([], ['tot", 0, 20));
    assert!(labels.contains(&"total".to_string()), "completion of a group spec: {labels:?}");
    let labels = completion_labels(&mut session, &path, position_of(&content, "filtered('q", 0, 11));
    assert!(labels.contains(&"qty".to_string()) && !labels.contains(&"total".to_string()), "completion on the comodel: {labels:?}");

    let found = spots(&references(&mut session, &path, position_of(&content, "    qty = fields.Integer()", 0, 4)));
    for (needle, nth) in [("mapped('qty", 0), ("filtered('qty", 0), ("sorted('qty", 0), ("mapped('line_ids.qty", 0)] {
        let position = position_of(&content, needle, nth, needle.len() as u32 - 3);
        assert!(found.contains(&(file.clone(), position.line, position.character)), "references of qty hold {needle}: {found:?}");
    }
    let texts = renamed_texts(&mut session, &path, position_of(&content, "    qty = fields.Integer()", 0, 4), "quantity");
    let renamed = &texts["xml_lsp_thing.py"];
    for expected in ["mapped('quantity')", "filtered('quantity')", "sorted('quantity')", "mapped('line_ids.quantity')", "@api.depends('line_ids.quantity')"] {
        assert!(renamed.contains(expected), "rename of qty changes {expected}: {renamed}");
    }
}

/// The rename of a model also renames its XML id `model_<name>` (CSV `:id`, `ref=`) and the
/// `model` of `<function>`, and `<function model>` leads to the model.
pub fn test_rename_model_xml_ids(mut session: SessionInfo) {
    let data = module_file("data/xml_lsp_data.xml");
    let data_content = std::fs::read_to_string(&data).unwrap();
    let python = module_file("models/xml_lsp_thing.py");
    let content = std::fs::read_to_string(&python).unwrap();
    let class_line = line_of(&content, "class XmlLspThing(");
    let targets = definition_targets(&mut session, &data, position_of(&data_content, r#"<function model="xml_lsp.thing"#, 0, 20));
    assert_eq!(targets, vec![("xml_lsp_thing.py".to_string(), class_line)], "definition of <function model>");

    let texts = renamed_texts(&mut session, &python, position_of(&content, "_name = 'xml_lsp.thing'", 0, 10), "xml_lsp.item");
    let csv = &texts["ir.actions.server.csv"];
    assert!(csv.contains("action_server_thing_csv,Confirm the things,model_xml_lsp_item,"), "{csv}");
    assert!(csv.contains("module_xml_lsp.model_xml_lsp_thing_line"), "the id of another model is kept: {csv}");
    let xml = &texts["xml_lsp_data.xml"];
    assert!(xml.contains(r#"<field name="model_id" ref="model_xml_lsp_item"/>"#), "{xml}");
    assert!(xml.contains(r#"<function model="xml_lsp.item" name="action_confirm"/>"#), "{xml}");
    assert!(xml.contains(r#"<record id="thing_1" model="xml_lsp.item">"#), "{xml}");
    let views = &texts["xml_lsp_views.xml"];
    assert!(views.contains("<field name=\"model\">xml_lsp.item</field>") && views.contains("<field name=\"res_model\">xml_lsp.item</field>"), "{views}");
    let py = &texts["xml_lsp_thing.py"];
    assert!(py.contains("_name = 'xml_lsp.item'") && py.contains("fields.Many2one('xml_lsp.item')"), "{py}");
}

/// The fields named in the expressions of the views and actions: modifiers, domains, context,
/// xpaths. Definition, references and rename see them.
pub fn test_view_expressions(mut session: SessionInfo) {
    let views = module_file("views/xml_lsp_views.xml");
    let content = std::fs::read_to_string(&views).unwrap();
    let python = module_file("models/xml_lsp_thing.py");
    let python_content = std::fs::read_to_string(&python).unwrap();
    let py = "xml_lsp_thing.py".to_string();
    let total = line_of(&python_content, "    total = fields");
    let name = line_of(&python_content, "    name = fields");
    let partner = line_of(&python_content, "    partner_id = fields");
    let line_name = position_of(&python_content, "    name = fields", 1, 0).line;
    let qty = line_of(&python_content, "    qty = fields");
    let confirm = line_of(&python_content, "    def action_confirm");
    // (text ending inside the name, its occurrence, the expected target)
    let cases: Vec<(&str, usize, (String, u32))> = vec![
        (r#"readonly="tot"#, 0, (py.clone(), total)),
        (r#"invisible="not tot"#, 0, (py.clone(), total)),
        (r#"{'default_name': na"#, 0, (py.clone(), name)),
        (r#"<field name="qty" required="na"#, 0, (py.clone(), line_name)),
        (r#"//field[@name='tot"#, 0, (py.clone(), total)),
        (r#"/list/field[@name='qt"#, 0, (py.clone(), qty)),
        (r#"//button[@name='action_conf"#, 0, (py.clone(), confirm)),
        (r#"<field name="domain">[('tot"#, 0, (py.clone(), total)),
        (r#"filter_domain="[('partner_"#, 0, (py.clone(), partner)),
        (r#"domain="[('tot"#, 0, (py.clone(), total)),
        (r#"{'group_by': 'partner_"#, 0, (py.clone(), partner)),
    ];
    let mut failures = vec![];
    for (before, nth, expected) in cases {
        let position = position_of(&content, before, nth, before.chars().count() as u32);
        let targets = definition_targets(&mut session, &views, position);
        if targets != vec![expected.clone()] {
            failures.push(format!("{before}: {targets:?}, expected {expected:?}"));
        }
    }
    // on the comodel: `name` of res.partner, in the domain of `partner_id` and after `partner_id.`
    for before in [r#"domain="[('na"#, r#"filter_domain="[('partner_id.na"#] {
        let position = position_of(&content, before, 0, before.chars().count() as u32);
        let targets = definition_targets(&mut session, &views, position);
        if targets.is_empty() || targets.iter().any(|(file, _)| file == &py) {
            failures.push(format!("{before}: {targets:?}, expected the name of res.partner"));
        }
    }
    // not a field: a name of the evaluation context of a search view
    let targets = definition_targets(&mut session, &views, position_of(&content, "'ilike', sel", 0, 12));
    if !targets.is_empty() {
        failures.push(format!("self of a filter_domain: {targets:?}"));
    }
    assert!(failures.is_empty(), "definition failures:\n{}", failures.join("\n"));

    let found = spots(&references(&mut session, &python, position_of(&python_content, "    total = fields", 0, 4)));
    for (before, nth) in [(r#"readonly=""#, 0), (r#"invisible="not "#, 0), (r#"//field[@name='"#, 0), (r#"<field name="domain">[('"#, 0), (r#"<filter name="positive" string="Positive" domain="[('"#, 0)] {
        let position = position_of(&content, before, nth, before.chars().count() as u32);
        assert!(found.contains(&("xml_lsp_views.xml".to_string(), position.line, position.character)), "references of total hold {before}: {found:?}");
    }
    let texts = renamed_texts(&mut session, &python, position_of(&python_content, "    total = fields", 0, 4), "amount");
    let renamed = &texts["xml_lsp_views.xml"];
    for expected in [r#"readonly="amount &gt; 0""#, r#"invisible="not amount""#, "//field[@name='amount']", "<field name=\"domain\">[('amount', '>', 0)]", "domain=\"[('amount', '&gt;', 0)]\"", r#"<field name="amount" groups"#] {
        assert!(renamed.contains(expected), "rename of total changes {expected}: {renamed}");
    }
}

/// The rename at `position` is refused, by the preparation too.
fn assert_not_renamed(session: &mut SessionInfo, path: &str, position: Position, what: &str) {
    use odoo_ls_server::features::rename::RenameFeature;
    let at = lsp_types::TextDocumentPositionParams {
        text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
        position,
    };
    let prepared = RenameFeature::prepare(session, at.clone());
    assert!(prepared.is_none(), "prepare rename of {what}: {prepared:?}");
    let edit = RenameFeature::rename(session, lsp_types::RenameParams { text_document_position: at, new_name: "zzz".to_string(), work_done_progress_params: Default::default() });
    assert!(edit.is_none(), "rename of {what}: {edit:?}");
}

/// Only the name of a symbol is renamed, not another word of the text that leads to it: the module of an XML id, the id
/// `model_<name>`, `CDATA`, a part of the name of a model.
pub fn test_rename_of_the_name_only(mut session: SessionInfo) {
    let views = module_file("views/xml_lsp_expressions.xml");
    let content = std::fs::read_to_string(&views).unwrap();
    for (needle, delta) in [("groups=\"module_xml_lsp.group_expr_base", 10), ("ref('module_xml_lsp.group_expr_base", 7), ("ref=\"model_xml_lsp_lambda", 8), ("<![CDATA[xml_lsp.lambda", 4)] {
        assert_not_renamed(&mut session, &views, position_of(&content, needle, 0, delta), needle);
    }
    // the id itself, in each place
    for needle in ["groups=\"module_xml_lsp.group_expr_base", "ref('module_xml_lsp.group_expr_base", "<record id=\"group_expr_base"] {
        let position = position_of(&content, needle, 0, needle.len() as u32 - 2);
        let renamed = &renamed_texts(&mut session, &views, position, "group_new")["xml_lsp_expressions.xml"];
        for expected in ["groups=\"module_xml_lsp.group_new\"", "ref('module_xml_lsp.group_new')", "<record id=\"group_new\""] {
            assert!(renamed.contains(expected), "rename from {needle}: {expected} in {renamed}");
        }
    }
    // the model, from the text of a field: the whole name, with the ids Odoo makes of it
    for (needle, delta) in [("<![CDATA[xml_lsp.lambda", 10), ("<![CDATA[xml_lsp.lambda", 19), ("<field name=\"res_model\">xml_lsp.lambda", 34)] {
        let renamed = &renamed_texts(&mut session, &views, position_of(&content, needle, 0, delta), "xml_lsp.other")["xml_lsp_expressions.xml"];
        for expected in ["<![CDATA[xml_lsp.other]]>", "<field name=\"res_model\">xml_lsp.other</field>", "ref=\"model_xml_lsp_other\""] {
            assert!(renamed.contains(expected), "rename of the model from {needle}: {expected} in {renamed}");
        }
    }
}

/// A view that names no model: its arch is not on `ir.ui.view`, the fields of its record are.
pub fn test_view_without_model(mut session: SessionInfo) {
    let views = module_file("views/xml_lsp_expressions.xml");
    let content = std::fs::read_to_string(&views).unwrap();
    for needle in ["priority\" invisible", "active == 'nothing'"] {
        assert_eq!(definition_targets(&mut session, &views, position_of(&content, needle, 0, 2)), vec![], "definition of {needle}");
        let labels = completion_labels(&mut session, &views, position_of(&content, needle, 0, 1));
        assert!(!labels.iter().any(|label| label == "arch_db" || label == "priority"), "completion in {needle}: {labels:?}");
    }
    // what an extension puts beside a field its model does not have is on the model of a subview
    for needle in ["title\" string=\"in subview\"", "title == 'in subview'", "title\" string=\"in list\""] {
        assert_eq!(definition_targets(&mut session, &views, position_of(&content, needle, 0, 2)), vec![], "definition of {needle}");
    }
    assert!(!definition_targets(&mut session, &views, position_of(&content, "title\" string=\"of the view\"", 0, 2)).is_empty());
    let no_model = content.find("lambda_no_model").unwrap();
    let nth = content[..no_model].matches("<field name=\"arch\"").count() as u32;
    let target = definition_targets(&mut session, &views, position_of(&content, "<field name=\"arch\"", nth as usize, 15));
    assert!(target.iter().any(|(file, _)| file == "ir_ui_view.py"), "{target:?}");
}

/// Expressions that start with a blank or span lines, and those of `<attribute name="invisible">`.
pub fn test_expressions_of_attributes(mut session: SessionInfo) {
    let views = module_file("views/xml_lsp_expressions.xml");
    let content = std::fs::read_to_string(&views).unwrap();
    let models = module_file("models/lambda_cases.py");
    let python = std::fs::read_to_string(&models).unwrap();
    let title = vec![("lambda_cases.py".to_string(), line_of(&python, "    title = fields"))];
    for (needle, delta) in [("                    title\n", 21), ("\">not title", 7), ("[('title', '=', title", 4), ("[('title', '=', title", 17), ("title == 'title'", 1), ("[('title', '=', 1", 4)] {
        assert_eq!(definition_targets(&mut session, &views, position_of(&content, needle, 0, delta)), title, "definition of {needle} +{delta}");
    }
    let renamed = &renamed_texts(&mut session, &models, position_of(&python, "    title = fields", 0, 4), "label")["xml_lsp_expressions.xml"];
    let expected = content.replace("                    title\n", "                    label\n").replace("\">not title<", "\">not label<")
        .replace("[('title', '=', title)]", "[('label', '=', label)]").replace("title == 'title'", "label == 'title'")
        .replace("[('title', '=', 1)]", "[('label', '=', 1)]").replace("<field name=\"title\"", "<field name=\"label\"")
        .replace("/list/field[@name='title']", "/list/field[@name='label']")
        // in a subview the model of which is not known
        .replace("<field name=\"label\" string=\"in subview\"", "<field name=\"title\" string=\"in subview\"")
        .replace("<field name=\"label\" string=\"in list\"", "<field name=\"title\" string=\"in list\"");
    assert_eq!(renamed, &expected);
}

/// The lambdas of a receiver, of what is indexed or iterated are searched; the body of a lambda is no field path; the
/// scope of a comprehension is no symbol of the code; the name of a handler is its own.
pub fn test_lambdas_and_comprehensions(mut session: SessionInfo) {
    let path = module_file("models/lambda_cases.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let renamed = renamed_texts(&mut session, &path, position_of(&content, "    code = fields", 0, 4), "ref_code")["lambda_cases.py"].clone();
    // `sorted` gives records of a known type from 18.0 (`-> Self`)
    let first = if session.sync_odoo.version.major < 18 { "self.sorted(lambda r: r.ref_code)[0]" } else { "self.sorted(lambda r: r.ref_code)[0].ref_code" };
    for expected in ["self.filtered(lambda r: r.ref_code).mapped(lambda t: t.ref_code)", first, "{r.ref_code: r for r in self.filtered(lambda r: r.ref_code)}"] {
        assert!(renamed.contains(expected), "{expected} in {renamed}");
    }
    // completion
    let labels = completion_labels(&mut session, &path, position_after(&content, "lambda r: (r.titl"));
    assert!(labels.contains(&"title".to_string()) && !labels.iter().any(|l| l.starts_with('<')), "the fields of the record: {labels:?}");
    let labels = completion_labels(&mut session, &path, position_after(&content, "r.title == 'cod"));
    assert!(!labels.contains(&"code".to_string()), "a compared string is no field: {labels:?}");
    let labels = completion_labels(&mut session, &path, position_after(&content, "self.mapped('cod"));
    assert!(labels.contains(&"code".to_string()), "a string of `mapped` is a field path: {labels:?}");
    let labels = completion_labels(&mut session, &path, position_after(&content, "        self.mapped"));
    assert!(!labels.iter().any(|l| l.starts_with('<')), "no scope of a lambda or a comprehension: {labels:?}");
    // the first iterable is evaluated in the enclosing scope
    let targets = definition_targets(&mut session, &path, position_of(&content, "for line in line.child_ids", 0, 13));
    assert!(targets.contains(&("lambda_cases.py".to_string(), line_of(&content, "        line = self"))), "{targets:?}");
    // the target of a comprehension, where it is used before its `for`
    let targets = definition_targets(&mut session, &path, position_of(&content, "[line.title", 0, 2));
    assert_eq!(targets, vec![("lambda_cases.py".to_string(), line_of(&content, "[line.title"))]);
    // `except KeyError as e`: the name and its uses, not the `e` before
    for (needle, delta) in [("except KeyError as e", 19), ("print(e)", 6)] {
        let renamed = renamed_texts(&mut session, &path, position_of(&content, needle, 0, delta), "error")["lambda_cases.py"].clone();
        assert!(renamed.contains("except KeyError as error:") && renamed.contains("print(error)") && renamed.contains("        e = self\n") && renamed.contains("e.target_method()\n"), "from {needle}: {renamed}");
    }
    // the caller of a method called in a comprehension is the function
    use odoo_ls_server::features::hierarchy::HierarchyFeature;
    let item = HierarchyFeature::prepare_call_hierarchy(&mut session, lsp_types::CallHierarchyPrepareParams {
        text_document_position_params: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(&path) },
            position: position_of(&content, "def target_method", 0, 6),
        },
        work_done_progress_params: Default::default(),
    }).and_then(|items| items.into_iter().next()).expect("an item");
    let incoming = HierarchyFeature::incoming_calls(&mut session, lsp_types::CallHierarchyIncomingCallsParams {
        item, work_done_progress_params: Default::default(), partial_result_params: Default::default(),
    }).unwrap_or_default();
    let mut callers: Vec<String> = incoming.iter().map(|call| call.from.name.clone()).collect();
    callers.sort();
    assert_eq!(callers, ["handler", "in_comprehension"]);
}

/// The labels the XML completion offers at `position` (through the LSP handler).
fn xml_completion_labels(session: &mut SessionInfo, path: &str, position: Position) -> Vec<String> {
    let params = lsp_types::CompletionParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
        context: None,
    };
    match Odoo::handle_autocomplete(session, params).expect("completion") {
        Some(CompletionResponse::Array(items)) => items.into_iter().map(|i| i.label).collect(),
        Some(CompletionResponse::List(list)) => list.items.into_iter().map(|i| i.label).collect(),
        None => vec![],
    }
}

/// (file, content, text before the cursor, its occurrence, labels offered, labels not offered)
type CompletionCase<'a> = (&'a str, &'a str, &'a str, usize, &'a [&'a str], &'a [&'a str]);

/// Completion in XML data and views: field names (of the record, the view, the subview),
/// button methods, models, and XML ids by what the attribute takes.
pub fn test_xml_completion(mut session: SessionInfo) {
    let views = module_file("views/xml_lsp_views.xml");
    let views_content = std::fs::read_to_string(&views).unwrap();
    let data = module_file("data/xml_lsp_data.xml");
    let data_content = std::fs::read_to_string(&data).unwrap();
    let templates = module_file("views/xml_lsp_templates.xml");
    let templates_content = std::fs::read_to_string(&templates).unwrap();
    let cases: Vec<CompletionCase> = vec![
        // the field of a view, of a subview (the comodel), of a record
        (&views, &views_content, r#"<field name="par"#, 0, &["partner_id"], &["qty"]),
        (&views, &views_content, r#"<field name="q"#, 0, &["qty"], &["partner_id"]),
        (&data, &data_content, r#"<field name="par"#, 0, &["partner_id"], &["qty"]),
        // the method of a button
        (&views, &views_content, r#"<button name="action_c"#, 0, &["action_confirm"], &["name"]),
        // a model
        (&data, &data_content, r#"<record id="thing_1" model="xml_lsp.th"#, 0, &["xml_lsp.thing", "xml_lsp.thing.line"], &["res.partner"]),
        (&data, &data_content, r#"<function model="xml_lsp.th"#, 0, &["xml_lsp.thing"], &[]),
        (&views, &views_content, r#"<field name="model">xml_lsp.th"#, 0, &["xml_lsp.thing"], &[]),
        // the records of the comodel, by their full id or, for the module itself, the local one
        (&data, &data_content, r#"ref="base.main_"#, 0, &["base.main_partner"], &["base.main_company"]),
        (&data, &data_content, r#"ref="model_xml_lsp_th"#, 0, &["model_xml_lsp_thing", "model_xml_lsp_thing_line"], &[]),
        // groups, alone or in a list
        (&views, &views_content, r#"groups="gro"#, 0, &["group_xml_lsp", "group_xml_lsp_manager"], &["thing_1"]),
        (&views, &views_content, r#"!module_xml_lsp.gro"#, 0, &["module_xml_lsp.group_xml_lsp"], &["module_xml_lsp.thing_1"]),
        (&views, &views_content, r#"groups="base.group_sy"#, 0, &["base.group_system"], &["base.main_partner"]),
        // the parent of a menu, the view a template inherits, the template a template calls
        (&views, &views_content, r#"parent="menu_r"#, 0, &["menu_root"], &["thing_action"]),
        (&templates, &templates_content, r#"inherit_id="report_t"#, 0, &["report_thing"], &[]),
        (&templates, &templates_content, r#"t-call="module_xml_lsp.report_l"#, 0, &["module_xml_lsp.report_layout"], &[]),
    ];
    let mut failures = vec![];
    for (path, content, before, nth, expected, unexpected) in cases {
        let position = position_of(content, before, nth, before.chars().count() as u32);
        let labels = xml_completion_labels(&mut session, path, position);
        if !expected.iter().all(|e| labels.iter().any(|l| l == e)) || unexpected.iter().any(|u| labels.iter().any(|l| l == u)) {
            failures.push(format!("{before}: {labels:?}"));
        }
    }
    assert!(failures.is_empty(), "completion failures:\n{}", failures.join("\n"));
}

/// The expression of a `with` item is completed like any other expression, not with the names
/// of the scope.
pub fn test_with_item_completion(mut session: SessionInfo) {
    let path = module_file("models/xml_lsp_thing.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let labels = completion_labels(&mut session, &path, position_of(&content, "with self.env.cr.savepoint", 0, "with self.env.c".len() as u32));
    assert!(labels.contains(&"cr".to_string()), "self.env.c completes the attributes of Environment, got: {labels:?}");
    assert!(!labels.contains(&"XmlLspThing".to_string()), "not the names of the scope, got: {labels:?}");
    // `Environment.cr` has a type from 18.0 (`cr: BaseCursor`)
    if !crate::common::skip_before(&session, (18, 0), "the type of self.env.cr") {
        let labels = completion_labels(&mut session, &path, position_after(&content, "with self.env.cr.savepoint"));
        assert!(labels.contains(&"savepoint".to_string()), "self.env.cr.savepoint completes the attributes of the cursor, got: {labels:?}");
    }
}
