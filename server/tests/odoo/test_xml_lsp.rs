//! Navigation, references, rename and completion in the XML data and views of `module_xml_lsp`,
//! and in the strings of its Python code that name fields and XML ids.

use std::path::{Path, PathBuf};

use lsp_types::{CompletionResponse, Location, PartialResultParams, Position, WorkDoneProgressParams};
use odoo_ls_server::S;
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::features::completion::CompletionFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;

use crate::common::position_after;

pub(crate) fn module_file(relative: &str) -> String {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons").join("module_xml_lsp");
    for part in relative.split('/') {
        path = path.join(part);
    }
    path.sanitize()
}

/// The position of the `nth` occurrence (0-based) of `needle` in `content`, plus `delta` characters.
pub(crate) fn position_of(content: &str, needle: &str, nth: usize, delta: u32) -> Position {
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

pub(crate) fn references(session: &mut SessionInfo, path: &str, position: Position) -> Vec<Location> {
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
pub(crate) fn spots(locations: &[Location]) -> Vec<(String, u32, u32)> {
    let mut spots: Vec<_> = locations.iter()
        .map(|l| (l.uri.as_str().rsplit('/').next().unwrap().to_string(), l.range.start.line, l.range.start.character))
        .collect();
    spots.sort();
    spots
}

/// The module is valid Odoo: what the tests navigate is what Odoo loads.
pub fn test_xml_lsp_module_is_valid(mut session: SessionInfo) {
    let files: Vec<String> = ["models/xml_lsp_thing.py", "data/xml_lsp_data.xml", "data/ir.actions.server.csv", "views/xml_lsp_views.xml", "views/xml_lsp_templates.xml", "models/search_cases.py", "models/search_uses.py",
        "models/context_cases.py", "views/context_cases.xml", "views/context_cases_action.xml"]
        .iter().map(|f| module_file(f)).collect();
    let diagnostics = crate::common::get_diagnostics_for_paths(&mut session, &files);
    let found: Vec<String> = diagnostics.iter()
        .flat_map(|(path, diags)| diags.iter().map(move |d| format!("{}:{}: {:?} {}", path.rsplit('/').next().unwrap(), d.range.start.line + 1, d.code, d.message)))
        .collect();
    // three cases call what does not exist on purpose: a method of `super()`, `with_context` of the module `json` and of a class
    let found: Vec<String> = found.into_iter().filter(|report| !report.contains("'ctx_post'") && !report.contains("module 'json'") && !report.contains("class 'other'")).collect();
    assert!(found.is_empty(), "the module has diagnostics: {found:#?}");
}

/// `(file name, line)` of the targets of go-to-definition at `position`, sorted.
pub(crate) fn definition_targets(session: &mut SessionInfo, path: &str, position: Position) -> Vec<(String, u32)> {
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

pub(crate) fn hover_xml(session: &mut SessionInfo, path: &str, position: Position) -> Option<String> {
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
#[track_caller]
fn renamed_texts(session: &mut SessionInfo, path: &str, position: Position, new_name: &str) -> std::collections::BTreeMap<String, String> {
    renamed_files(session, path, position, new_name).into_iter()
        .map(|(path, (_, text))| (path.rsplit('/').next().unwrap().to_string(), text))
        .collect()
}

/// The lines a rename at `needle` of the file `path` changes, after it: `file: line`.
#[track_caller]
pub(crate) fn renamed_lines(session: &mut SessionInfo, path: &str, needle: &str, delta: u32, new_name: &str) -> Vec<String> {
    let content = std::fs::read_to_string(path).unwrap();
    let mut lines = vec![];
    for (path, (old, new)) in renamed_files(session, path, position_of(&content, needle, 0, delta), new_name) {
        let file = path.rsplit('/').next().unwrap();
        lines.extend(old.lines().zip(new.lines()).filter(|(old, new)| old != new).map(|(_, new)| format!("{file}: {}", new.trim())));
    }
    lines
}

/// The texts of the files the rename at `position` changes, before and after it, by path.
#[track_caller]
pub(crate) fn renamed_files(session: &mut SessionInfo, path: &str, position: Position, new_name: &str) -> std::collections::BTreeMap<String, (String, String)> {
    use odoo_ls_server::features::rename::RenameFeature;
    let params = lsp_types::RenameParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        new_name: new_name.to_string(),
        work_done_progress_params: Default::default(),
    };
    let edit = RenameFeature::rename(session, params).unwrap_or_else(|| panic!("a rename at {path} {position:?}"));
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
        texts.insert(file_path, (content, lines.join("\n")));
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
            (line("//list/field[@name='name']", 0), "<xpath expr=\"//list/field[@name='label']\" position=\"attributes\">".into()),
            (line("//*[@name='line_ids']/list/field[@name='name']", 0), "<xpath expr=\"//*[@name='line_ids']/list/field[@name='label']\" position=\"attributes\">".into()),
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

/// A member is renamed with its overrides (a mixin, an extension, a Python subclass), or not at all when one is not of
/// the workspace; the name of a class is not a word of its model.
pub fn test_rename_of_members(mut session: SessionInfo) {
    use odoo_ls_server::features::rename::RenameFeature;
    let path = module_file("models/member_cases.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let views = std::fs::read_to_string(module_file("views/member_cases.xml")).unwrap();
    // from the mixin, the extension and a use: all the same
    let (of_mixin, other) = content.split_at(content.find("class member(").unwrap());
    for (needle, nth, delta) in [("    stage = fields", 0, 4), ("    stage = fields", 1, 4), ("return self.stage\n", 0, 12)] {
        let texts = renamed_texts(&mut session, &path, position_of(&content, needle, nth, delta), "phase");
        let expected = of_mixin.replace("    stage = ", "    phase = ").replace("self.stage", "self.phase") + other;
        assert_eq!(texts["member_cases.py"], expected, "from {needle} {nth}");
        let expected = views.replacen("<field name=\"stage\" invisible=\"not stage\"/>", "<field name=\"phase\" invisible=\"not phase\"/>", 1);
        assert_eq!(texts["member_cases.xml"], expected, "from {needle} {nth}");
        assert_eq!(texts.len(), 2, "{:?}", texts.keys());
    }
    for nth in [0, 1] {
        let texts = renamed_texts(&mut session, &path, position_of(&content, "def act_stage", nth, 5), "act_phase");
        // `other` may be anything
        let expected = content.replace("def act_stage", "def act_phase").replace("super().act_stage", "super().act_phase");
        assert_eq!(texts["member_cases.py"], expected);
        assert_eq!(texts["member_cases.xml"], views.replace("act_stage", "act_phase"));
    }
    for (needle, nth, delta) in [("def area_of", 0, 5), ("def area_of", 1, 5), ("super().area_of", 0, 9)] {
        let texts = renamed_texts(&mut session, &path, position_of(&content, needle, nth, delta), "surface");
        let (shapes, no_shape) = content.split_at(content.find("class NoShape").unwrap());
        assert_eq!(texts["member_cases.py"], shapes.replace("area_of", "surface") + no_shape, "from {needle} {nth}");
    }
    // all the declarations of a class: the accessors of a property, the signatures of an overload
    let uses_path = module_file("models/member_uses.py");
    let uses = std::fs::read_to_string(&uses_path).unwrap();
    let (before_tank, rest) = content.split_at(content.find("class Tank").unwrap());
    let (tanks, functions) = rest.split_at(rest.find("@overload\ndef depth_of").unwrap());
    for (path, text, needle, count, delta) in [(&path, &content, "def level", 4, 4), (&path, &content, "@level", 2, 1), (&path, &content, "super().level", 1, 8), (&uses_path, &uses, "tank.level", 2, 5)] {
        for nth in 0..count {
            let texts = renamed_texts(&mut session, path, position_of(text, needle, nth, delta), "height");
            assert_eq!(texts["member_cases.py"], before_tank.to_string() + &tanks.replace("level", "height") + functions, "from {needle} {nth}");
            assert_eq!(texts["member_uses.py"], uses.replace("level", "height"), "from {needle} {nth}");
        }
    }
    for (path, text, needle, count, delta) in [(&path, &content, "    def fill", 4, 8), (&path, &content, "super().fill", 1, 8), (&uses_path, &uses, "tank.fill", 1, 5)] {
        for nth in 0..count {
            let texts = renamed_texts(&mut session, path, position_of(text, needle, nth, delta), "pour");
            assert_eq!(texts["member_cases.py"], before_tank.to_string() + &tanks.replace("fill", "pour") + functions, "from {needle} {nth}");
            assert_eq!(texts["member_uses.py"], uses.replace("fill", "pour"), "from {needle} {nth}");
        }
    }
    // from another file: also the uses in the file of the definition
    for (name, count) in [("depth_of", 3), ("width_of", 1)] {
        let def = format!("def {name}");
        let mut positions: Vec<_> = (0..count).map(|nth| (&path, position_of(&content, &def, nth, 5))).collect();
        positions.push((&path, position_of(&content, &format!("return {name}"), 0, 8)));
        positions.push((&uses_path, position_of(&uses, &format!("member_cases.{name}"), 0, 14)));
        for (path, position) in positions {
            let texts = renamed_texts(&mut session, path, position, "renamed");
            assert_eq!(texts["member_cases.py"], content.replace(name, "renamed"), "from {path} {position:?}");
            assert_eq!(texts["member_uses.py"], uses.replace(name, "renamed"), "from {path} {position:?}");
        }
    }
    // Find References sees them too
    let found = references(&mut session, &uses_path, position_of(&uses, "member_cases.width_of", 0, 14));
    let recursion = position_of(&content, "return width_of", 0, 7);
    assert!(found.iter().any(|location| FileMgr::uri2pathname(location.uri.as_str()) == path && location.range.start == recursion), "{found:?}");
    // a class and its model
    for needle in ["class member(", "isinstance(self, member)"] {
        let delta = needle.find("member").unwrap() as u32;
        let texts = renamed_texts(&mut session, &path, position_of(&content, needle, 0, delta), "Renamed");
        assert_eq!(texts["member_cases.py"], content.replace("class member(", "class Renamed(").replace("(self, member)", "(self, Renamed)"), "from {needle}");
        assert_eq!(texts.len(), 1, "{:?}", texts.keys());
    }
    // the files of Odoo name its model only
    let texts = renamed_texts(&mut session, &path, position_of(&content, "class PartnerOverride", 0, 7), "Renamed");
    assert_eq!(texts["member_cases.py"], content.replace("PartnerOverride", "Renamed"));
    assert_eq!(texts.len(), 1, "{:?}", texts.keys());
    // what Odoo declares too
    for (needle, delta) in [("    name = fields.Char()\n    member_note", 4), ("def write(self, vals)", 4), ("related='name'", 10)] {
        let position = lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(&path) },
            position: position_of(&content, needle, 0, delta),
        };
        assert!(RenameFeature::prepare(&mut session, position.clone()).is_none(), "prepare from {needle}");
        let params = lsp_types::RenameParams { text_document_position: position, new_name: "other".to_string(), work_done_progress_params: WorkDoneProgressParams::default() };
        assert!(RenameFeature::rename(&mut session, params).is_none(), "rename from {needle}");
    }
    let texts = renamed_texts(&mut session, &path, position_of(&content, "member_note = ", 0, 1), "note");
    assert_eq!(texts["member_cases.py"], content.replace("member_note = ", "note = "));
}

/// A name of a function is renamed in its whole scope, with the arguments of the calls that name a parameter; a name of
/// a file with its imports, its annotations written as strings and `__all__`, and not the locals of the same name.
pub fn test_rename_of_scopes(mut session: SessionInfo) {
    let path = module_file("models/scope_cases.py");
    let uses_path = module_file("models/scope_uses.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let uses = std::fs::read_to_string(&uses_path).unwrap();
    let part = |text: &str, from: &str, to: &str| -> (usize, usize) {
        let start = text.find(from).unwrap();
        (start, start + text[start..].find(to).unwrap())
    };
    // renamed in a part of the file only
    let replaced = |text: &str, (start, end): (usize, usize), name: &str, new: &str| {
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let mut result = String::new();
        let mut last = 0;
        for (index, _) in text.match_indices(name) {
            let whole = !text[..index].ends_with(is_name) && !text[index + name.len()..].starts_with(is_name);
            if whole && start <= index && index < end {
                result += &text[last..index];
                result += new;
                last = index + name.len();
            }
        }
        result + &text[last..]
    };
    let all = |text: &str| (0, text.len());
    let body = part(&content, "def scoped_function", "class ScopedClass");
    let method = part(&content, "    def method", "    def local_total");
    let mut failures = vec![];
    let mut check = |from: &str, texts: &std::collections::BTreeMap<String, String>, expected: &[(&str, String)]| {
        for (file, text) in expected {
            if texts.get(*file) != Some(text) {
                failures.push(format!("{from}: {file}\n{}\nexpected\n{text}", texts.get(*file).map_or("nothing", String::as_str)));
            }
        }
        if texts.len() != expected.len() {
            failures.push(format!("{from}: {:?}", texts.keys()));
        }
    };
    // a parameter: assigned again, in a closure, not the target of a comprehension; named by a call elsewhere
    for (needle, nth) in [("scoped_arg, other", 0), ("scoped_arg = scoped_arg", 0), ("scoped_arg, scoped_kw", 0)] {
        let texts = renamed_texts(&mut session, &path, position_of(&content, needle, nth, 1), "new_name");
        let expected = replaced(&content, body, "scoped_arg", "new_name")
            .replace("[new_name for new_name in", "[scoped_arg for scoped_arg in");
        check(needle, &texts, &[("scope_cases.py", expected), ("scope_uses.py", uses.replace("scoped_arg=1", "new_name=1"))]);
    }
    let texts = renamed_texts(&mut session, &path, position_of(&content, "for scoped_arg in", 0, 5), "new_name");
    check("the target of a comprehension", &texts, &[("scope_cases.py", content.replace("[scoped_arg for scoped_arg in", "[new_name for new_name in"))]);
    let texts = renamed_texts(&mut session, &path, position_of(&content, "lambda other_arg", 0, 8), "new_name");
    check("a parameter of a lambda", &texts, &[("scope_cases.py", content.replace("lambda other_arg: other_arg", "lambda new_name: new_name"))]);
    let texts = renamed_texts(&mut session, &path, position_of(&content, "other_arg=1", 0, 1), "new_name");
    let expected = content.replace("other_arg", "new_name").replace("lambda new_name: new_name", "lambda other_arg: other_arg");
    check("a parameter named by calls", &texts, &[("scope_cases.py", expected), ("scope_uses.py", uses.replace("other_arg", "new_name"))]);
    for (name, count) in [("scoped_rest", 2), ("scoped_kw", 2)] {
        for nth in 0..count {
            let texts = renamed_texts(&mut session, &path, position_of(&content, name, nth, 1), "new_name");
            check(name, &texts, &[("scope_cases.py", content.replace(name, "new_name"))]);
        }
    }
    // bound by a loop, an assignment, `with`, `:=` and `nonlocal`
    for nth in 0..content.matches("scoped_val ").count().min(4) {
        let texts = renamed_texts(&mut session, &path, position_of(&content, "scoped_val ", nth, 1), "new_name");
        check("scoped_val", &texts, &[("scope_cases.py", replaced(&content, method, "scoped_val", "new_name"))]);
    }
    let texts = renamed_texts(&mut session, &path, position_of(&content, "scoped_vals: ", 0, 1), "new_name");
    check("scoped_vals", &texts, &[("scope_cases.py", content.replace("scoped_vals", "new_name"))]);
    // of a constructor: the calls of the class, and of the classes that have it from it
    let texts = renamed_texts(&mut session, &path, position_of(&content, "scoped_init)", 0, 1), "new_name");
    check("scoped_init", &texts, &[("scope_cases.py", content.replace("scoped_init", "new_name"))]);
    // of an overloaded method
    for nth in 0..3 {
        let texts = renamed_texts(&mut session, &path, position_of(&content, "def signed(self, ", nth, 17), "new_name");
        check("scoped_sign", &texts, &[("scope_cases.py", content.replace("scoped_sign", "new_name")), ("scope_uses.py", uses.replace("scoped_sign", "new_name"))]);
    }
    // the captures of a pattern
    for name in ["scoped_key", "scoped_others"] {
        let texts = renamed_texts(&mut session, &uses_path, position_of(&uses, name, 0, 1), "new_name");
        check(name, &texts, &[("scope_uses.py", uses.replace(name, "new_name"))]);
    }
    // of the file: not a local of the same name
    for (needle, delta) in [("scoped_total = 0\n\n", 1), ("global scoped_total", 9), ("key=scoped_total", 6), ("scoped_import, scoped_total", 17)] {
        let texts = renamed_texts(&mut session, &path, position_of(&content, needle, 0, delta), "new_name");
        let local = part(&content, "    def local_total", "    def global_total");
        let expected = replaced(&content, (0, local.0), "scoped_total", "new_name");
        let shift = expected.len() - content.len() + local.1;
        let expected = replaced(&expected, (shift, expected.len()), "scoped_total", "new_name");
        check(needle, &texts, &[("scope_cases.py", expected), ("scope_uses.py", uses.replace("scoped_total as", "new_name as"))]);
    }
    let texts = renamed_texts(&mut session, &path, position_of(&content, "scoped_total = 0\n        scoped", 0, 1), "new_name");
    check("a local", &texts, &[("scope_cases.py", replaced(&content, part(&content, "    def local_total", "    def global_total"), "scoped_total", "new_name"))]);
    // a class: annotations written as strings, `__all__`, not another string
    for (path, text, needle, delta) in [(&path, &content, "class ScopedClass", 6), (&path, &content, "\"ScopedClass\"", 2), (&path, &content, "list[ScopedClass", 6),
        (&uses_path, &uses, "import ScopedClass", 8), (&uses_path, &uses, "\"ScopedClass\"", 2), (&uses_path, &uses, "scope_cases.ScopedClass", 13), (&uses_path, &uses, "case ScopedClass", 6)] {
        let texts = renamed_texts(&mut session, path, position_of(text, needle, 0, delta), "NewClass");
        let expected = replaced(&content, all(&content), "ScopedClass", "NewClass").replace("key=\"NewClass\"", "key=\"ScopedClass\"");
        check(needle, &texts, &[("scope_cases.py", expected), ("scope_uses.py", replaced(&uses, all(&uses), "ScopedClass", "NewClass"))]);
    }
    // a name bound by an import too
    let texts = renamed_texts(&mut session, &path, position_of(&content, "scoped_import = None", 0, 1), "new_name");
    let expected = content.replace("scoped_import", "new_name").replace("import new_name\n", "import scoped_import as new_name\n");
    check("a fallback", &texts, &[("scope_cases.py", expected)]);
    let texts = renamed_texts(&mut session, &path, position_of(&content, "def scoped_helper", 0, 5), "new_name");
    let expected = content.replace("scoped_helper", "new_name").replace("import new_name\n", "import scoped_helper as new_name\n");
    check("a method imported in another branch", &texts, &[("scope_cases.py", expected)]);
    let texts = renamed_texts(&mut session, &uses_path, position_of(&uses, "def scoped_import", 0, 5), "new_name");
    check("an imported function", &texts, &[("scope_cases.py", content.replace("scoped_import", "new_name")), ("scope_uses.py", uses.replace("scoped_import", "new_name"))]);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // Find References: the annotations written as strings, not the locals of the same name
    let lines = |session: &mut SessionInfo, text: &str, path: &str, needle: &str, delta: u32| -> Vec<u32> {
        let mut lines: Vec<u32> = references(session, path, position_of(text, needle, 0, delta)).into_iter()
            .filter(|location| FileMgr::uri2pathname(location.uri.as_str()) == path)
            .map(|location| location.range.start.line).collect();
        lines.dedup();
        lines
    };
    let found = lines(&mut session, &content, &path, "scoped_total = 0\n\n", 1);
    for local in [line_of(&content, "        scoped_total = 0"), line_of(&content, "        scoped_total += 1")] {
        assert!(!found.contains(&local), "{found:?} without {local}");
    }
    let found = lines(&mut session, &content, &path, "class ScopedClass", 6);
    for annotated in [line_of(&content, "    def method"), line_of(&content, "def annotated"), line_of(&content, "    z: ")] {
        assert!(found.contains(&annotated), "{found:?} with {annotated}");
    }
    // a word of Python is no name
    use odoo_ls_server::features::rename::RenameFeature;
    let params = lsp_types::RenameParams {
        text_document_position: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(&path) },
            position: position_of(&content, "class ScopedClass", 0, 6),
        },
        new_name: "class".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    };
    assert!(RenameFeature::rename(&mut session, params).is_none());
    // definition in an annotation written as a string
    let targets = definition_targets(&mut session, &uses_path, position_of(&uses, "scope_cases.ScopedClass", 0, 13));
    assert_eq!(targets, vec![("scope_cases.py".to_string(), line_of(&content, "class ScopedClass"))]);
}

/// Every form that names a field, a model or an XML id is renamed: `r['x']`, lists of fields and of groups, nested
/// values, the attributes of a view, the cells and the headers of a CSV file, the files a module loads itself.
pub fn test_rename_of_references(mut session: SessionInfo) {
    let python = module_file("models/reference_cases.py");
    let views_path = module_file("views/reference_cases.xml");
    let csv = module_file("data/xml_lsp.ref.sale.csv");
    let converted = module_file("data/converted_cases.xml");
    let read = |path: &str| std::fs::read_to_string(path).unwrap();
    let files: Vec<(String, String)> = [&python, &views_path, &csv, &converted].iter().map(|path| (std::path::Path::new(path.as_str()).file_name().unwrap().to_str().unwrap().to_string(), read(path))).collect();
    let (content, views) = (read(&python), read(&views_path));
    // what is no reference
    let keep = |text: String, name: &str, new: &str| {
        let mut text = text.replace(name, new);
        for kept in ["<field name=\"name\">NAME</field>", "== 'NAME' or", "{'NAMEs':", ">NAME</field>", "%(NAME)s %%(NAME)d"] {
            if !name.contains('.') {
                text = text.replace(&kept.replace("NAME", new), &kept.replace("NAME", name));
            }
        }
        text
    };
    let mut failures = vec![];
    let mut check = |session: &mut SessionInfo, path: &str, position: Position, name: &str, new: &str| {
        let texts = renamed_texts(session, path, position, new);
        for (file, text) in files.iter() {
            let expected = keep(text.clone(), name, new);
            let found = texts.get(file).unwrap_or(text);
            if *found != expected {
                failures.push(format!("{name} from {path} {position:?}: {file}\n{found}\nexpected\n{expected}"));
            }
        }
    };
    for (path, text, needle, delta) in [(&python, &content, "    order_mark = fields", 5), (&python, &content, "record['order_mark']", 9), (&python, &content, "read(['order_mark']", 8),
        (&python, &content, "_rec_name = 'order_mark'", 14), (&python, &content, "parent_id.order_mark", 12), (&views_path, &views, "label for=\"order_mark", 12),
        (&views_path, &views, "parent.order_mark", 8), (&views_path, &views, "date=\"order_mark", 8), (&views_path, &views, "add=\"order_mark", 6), (&views_path, &views, "[('order_mark'", 4),
        (&views_path, &views, "desc\" default_group_by=\"order_mark", 24), (&views_path, &views, "@name='order_mark' and", 8)] {
        check(&mut session, path, position_of(text, needle, 0, delta), "order_mark", "new_mark");
    }
    for (path, text, needle, delta) in [(&python, &content, "    line_mark = fields", 5), (&python, &content, "(0, 0, {'line_mark'", 9), (&python, &content, "create({'line_mark'", 10),
        (&python, &content, "[], ['line_mark'", 6), (&views_path, &views, "default_order=\"line_mark", 16), (&views_path, &views, "decoration-info=\"line_mark", 18)] {
        check(&mut session, path, position_of(text, needle, 0, delta), "line_mark", "new_mark");
    }
    check(&mut session, &python, position_of(&content, "xml_lsp.ref.order'", 0, 3), "xml_lsp.ref.order", "xml_lsp.new");
    for (path, text, needle, delta, name) in [(&views_path, &views, "record id=\"group_mark", 12, "group_mark"), (&python, &content, "user,module_xml_lsp.group_mark", 22, "group_mark"),
        (&python, &content, "'module_xml_lsp.group_mark,!", 20, "group_mark"), (&views_path, &views, "base.group_user,module_xml_lsp.group_mark", 33, "group_mark"), (&views_path, &views, "add=\"module_xml_lsp.group_mark", 22, "group_mark"),
        (&views_path, &views, "record id=\"action_mark", 12, "action_mark"), (&views_path, &views, "name\">%(module_xml_lsp.action_mark", 25, "action_mark"),
        (&views_path, &views, "ref('record_mark", 6, "record_mark"), (&views_path, &views, "delete id=\"record_mark", 12, "record_mark"),
        (&views_path, &views, "t-call=\"module_xml_lsp.template_mark", 24, "template_mark"), (&views_path, &views, "template id=\"template_mark", 14, "template_mark")] {
        check(&mut session, path, position_of(text, needle, 0, delta), name, "new_id");
    }
    let cells = read(&csv);
    check(&mut session, &csv, position_of(&cells, "a,record_mark", 0, 3), "record_mark", "new_id");
    check(&mut session, &csv, position_of(&cells, "parent_id/order_mark", 0, 12), "order_mark", "new_mark");
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    // the module of an XML id
    use odoo_ls_server::features::rename::RenameFeature;
    for (path, text, needle, delta) in [(&python, &content, "'module_xml_lsp.group_mark", 3), (&views_path, &views, "t-call=\"module_xml_lsp", 10)] {
        let position = lsp_types::TextDocumentPositionParams { text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) }, position: position_of(text, needle, 0, delta) };
        assert!(RenameFeature::prepare(&mut session, position).is_none(), "{needle}");
    }
    // through `_inherits`, a mixin and relations, in files that depend on neither
    let (cases, uses, cells) = (module_file("models/chain_cases.py"), module_file("models/chain_uses.py"), module_file("data/xml_lsp.chain.product.csv"));
    for name in ["tmpl_mark", "mixin_mark", "own_mark"] {
        for (path, needle) in [(&cases, format!("    {name} = fields")), (&uses, format!("related='order_id.product_id.{name}"))] {
            let text = read(path);
            let texts = renamed_texts(&mut session, path, position_of(&text, &needle, 0, needle.find(name).unwrap() as u32 + 1), "new_mark");
            for file in [&cases, &uses, &cells] {
                let file_name = std::path::Path::new(file.as_str()).file_name().unwrap().to_str().unwrap();
                assert_eq!(texts.get(file_name).map(String::as_str), Some(read(file).replace(name, "new_mark").as_str()), "{name} from {path}: {file_name}");
            }
            assert_eq!(texts.len(), 3, "{name} from {path}");
        }
    }
    // a field of the model hides that of `_inherits`
    let (start, end) = (content.find("class RefTemplate").unwrap(), content.find("class RefProduct").unwrap());
    let texts = renamed_texts(&mut session, &python, position_of(&content, "both_mark = fields", 0, 1), "new_mark");
    let expected = content[..start].to_string() + &content[start..end].replace("both_mark", "new_mark") + &content[end..].replace("tmpl_id.both_mark", "tmpl_id.new_mark");
    assert_eq!(texts["reference_cases.py"], expected);
    let texts = renamed_texts(&mut session, &python, position_of(&content, "both_mark = fields", 1, 1), "new_mark");
    let expected = content[..end].to_string() + &content[end..].replace("both_mark", "new_mark").replace("tmpl_id.new_mark", "tmpl_id.both_mark");
    assert_eq!(texts["reference_cases.py"], expected);
}

/// Where a field, a method, a model and an XML id are named in Python, XML and CSV, each on the model it is of; a value
/// spelled as they are is another thing.
pub fn test_rename_of_values(mut session: SessionInfo) {
    let python = module_file("models/value_cases.py");
    let views = module_file("views/value_cases.xml");
    let cases: &[(&String, &str, u32, &str, &[&str])] = &[
        (&python, "    value_mark = fields", 5, "new_mark", &[
            r#"xml_lsp.value.inherits.csv: id,value_mark,line_ids/new_mark"#,
            r#"xml_lsp.value.line.csv: id,new_mark,order_id/value_mark,order_id/id"#,
            r#"value_cases.py: new_mark = fields.Char()"#,
            r#"value_cases.py: line_ids = fields.One2many('xml_lsp.value.line', 'order_id', domain=[('new_mark', '!=', 'value_mark')])"#,
            r#"value_cases.py: more_ids = fields.One2many('xml_lsp.value.line', 'order_id', domain="[('new_mark', '=', value_mark)]")"#,
            r#"value_cases.py: any_ids = fields.Many2many('xml_lsp.value.line', domain=lambda self: [('new_mark', '=', self.value_mark)])"#,
            r#"value_cases.py: self.search([('line_ids', 'any', [('new_mark', '=', 1)]), '|', ('more_ids', 'not any', [('order_id.value_mark', '=', 1)])])"#,
            r#"value_cases.xml: <list><field name="new_mark"/></list>"#,
            r#"value_cases.xml: <list><field name="new_mark" column_invisible="parent.value_mark" invisible="new_mark"/></list>"#,
            r#"value_cases.xml: <xpath expr="//field[@name='more_ids']/list/field[@name='new_mark']" position="attributes">"#,
            r#"value_cases.xml: <xpath expr="//list/field[@name='new_mark']" position="after"><field name="order_id"/></xpath>"#,
        ]),
        (&python, "value_mark = fields.Char()\n    coin_id", 1, "new_mark", &[
            r#"xml_lsp.value.inherits.csv: id,new_mark,line_ids/value_mark"#,
            r#"xml_lsp.value.line.csv: id,value_mark,order_id/new_mark,order_id/id"#,
            r#"value_cases.py: new_mark = fields.Char()"#,
            r#"value_cases.py: more_ids = fields.One2many('xml_lsp.value.line', 'order_id', domain="[('value_mark', '=', new_mark)]")"#,
            r#"value_cases.py: any_ids = fields.Many2many('xml_lsp.value.line', domain=lambda self: [('value_mark', '=', self.new_mark)])"#,
            r#"value_cases.py: self.search([('state', '=', 'value_mark'), ('state', 'in', ['value_mark', 'done']), ('new_mark', '=', 1)])"#,
            r#"value_cases.py: self.search([('line_ids', 'any', [('value_mark', '=', 1)]), '|', ('more_ids', 'not any', [('order_id.new_mark', '=', 1)])])"#,
            r#"value_cases.py: self.new({'new_mark': 'value_mark'})"#,
            r#"value_cases.py: self.copy({'new_mark': self._fields['new_mark']})"#,
            r#"value_cases.py: self.line_ids.mark_value(value_mark=self.new_mark)"#,
            r#"value_cases.py: return dict(value_mark=1), getattr(self, 'new_mark')"#,
            r#"value_cases.xml: <field name="domain" eval="[('new_mark', '=', 'value_mark'), ('id', '=', ref('value_record'))]"/>"#,
            r#"value_cases.xml: <field name="context">{'group_by': ['new_mark'], 'search_default_value_mark': 1}</field>"#,
            r#"value_cases.xml: <label for="new_mark"/>"#,
            r#"value_cases.xml: <field name="state" context="{'a': %(value_action)d, 'b': new_mark}" invisible="new_mark == %(value_action)d"/>"#,
            r#"value_cases.xml: <xpath expr="//label[@for='new_mark']" position="after"><field name="new_mark"/></xpath>"#,
            r#"value_cases.xml: <list><field name="value_mark" column_invisible="parent.new_mark" invisible="value_mark"/></list>"#,
            r#"value_cases.xml: <attribute name="column_invisible">parent.new_mark</attribute>"#,
            r#"value_cases.xml: <progressbar field="new_mark" colors="{'value_mark': 'success'}"/>"#,
            r#"value_cases.xml: <templates><t t-name="card"><field name="new_mark"/><t t-if="record.new_mark.raw_value == 'value_mark'"/></t></templates>"#,
            r#"value_cases.xml: <field name="domain_force">[('new_mark', '=', 'value_mark'), ('id', '=', user.id)]</field>"#,
            r#"value_cases.xml: <field name="domain">[('new_mark', '=', 1)]</field>"#,
            r#"value_cases.xml: <field name="context">{'group_by': ['new_mark']}</field>"#,
            r#"value_cases.xml: <field name="field_id" ref="field_xml_lsp_value_order__new_mark"/>"#,
            r#"value_cases.xml: <field name="new_mark">value_mark</field>"#,
            r#"value_cases.xml: <delete model="xml_lsp.value.order" search="[('new_mark', '=', 'value_mark')]"/>"#,
            r#"value_cases.xml: <value model="xml_lsp.value.order" search="[('new_mark', '=', 1)]"/>"#,
        ]),
        (&python, "coin_id = ", 1, "new_id", &[
            r#"value_cases.py: new_id = fields.Many2one('res.currency')"#,
            r#"value_cases.py: amount = fields.Monetary(currency_field='new_id')"#,
            r#"value_cases.xml: <field name="new_id" model="res.currency" search="[('name', '=', 'value_mark')]"/>"#,
        ]),
        (&python, "_default_state()", 1, "new_state", &[
            r#"value_cases.py: state = fields.Selection([('value_mark', 'value_mark'), ('done', 'Done')], default=lambda self: self.new_state())"#,
            r#"value_cases.py: def new_state(self):"#,
        ]),
        (&python, "kept_id = ", 1, "new_id", &[
            r#"value_cases.py: _inherits = {'xml_lsp.value.order': 'new_id'}"#,
            r#"value_cases.py: new_id = fields.Many2one('xml_lsp.value.order', required=True, ondelete='cascade')"#,
        ]),
        (&python, "def act_value", 5, "new_act", &[
            r#"value_cases.py: def new_act(self):"#,
            r#"value_cases.xml: <a name="new_act" type="object"/>"#,
            r#"value_cases.xml: <xpath expr="//a[@name='new_act']" position="attributes"><attribute name="name">new_act</attribute></xpath>"#,
            r#"value_cases.xml: <function model="xml_lsp.value.order" name="new_act">"#,
        ]),
        (&python, "_name = 'xmllspword'", 10, "newword", &[
            r#"value_cases.py: _name = 'newword'"#,
            r#"value_cases.py: word_id = fields.Many2one('newword')"#,
            r#"value_cases.py: self.env['newword'].search([('xmllspword', '=', 'xmllspword')]).write({'xmllspword': 'xmllspword'})"#,
        ]),
        (&python, "    xmllspword = ", 5, "new_word", &[
            r#"value_cases.py: new_word = fields.Selection([('xmllspword', 'Word')], default='xmllspword')"#,
            r#"value_cases.py: self.env['xmllspword'].search([('new_word', '=', 'xmllspword')]).write({'new_word': 'xmllspword'})"#,
            r#"value_cases.py: return vals['xmllspword'], self.new_word == 'xmllspword'"#,
        ]),
        (&views, "id=\"value_action", 5, "new_action", &[
            r#"value_cases.xml: <record id="new_action" model="ir.actions.act_window">"#,
            r#"value_cases.xml: <field name="state" context="{'a': %(new_action)d, 'b': value_mark}" invisible="value_mark == %(new_action)d"/>"#,
        ]),
        (&views, "template id=\"value_template", 15, "new_template", &[
            r#"value_cases.xml: <template id="new_template"><span t-field="o.value_mark"/><t t-call="module_xml_lsp.new_template"/></template>"#,
            r#"value_cases.xml: <template id="value_template_extension" inherit_id="module_xml_lsp.new_template">"#,
            r#"value_cases.xml: <xpath expr="//t[@t-call='module_xml_lsp.new_template']" position="after"><span/></xpath>"#,
            r#"value_cases.xml: <field name="report_name">module_xml_lsp.new_template</field>"#,
            r#"value_cases.xml: <field name="report_file">module_xml_lsp.new_template</field>"#,
        ]),
        (&views, "asset id=\"value_asset", 12, "new_asset", &[
            r#"value_cases.xml: <asset id="new_asset" name="value"><bundle>web.assets_backend</bundle><path>module_xml_lsp/static/src/value.js</path></asset>"#,
            r#"value_cases.xml: <asset id="module_xml_lsp.new_asset" name="value"><bundle>web.assets_backend</bundle><path>module_xml_lsp/static/src/value.js</path></asset>"#,
        ]),
    ];
    for &(path, needle, delta, new, expected) in cases {
        let found = renamed_lines(&mut session, path, needle, delta, new);
        assert_eq!(found, expected, "{needle}:\n{}", found.join("\n"));
    }
}

/// Where a name of Python is bound, imported (also under another name, by a package, by `*`) and read, and what names a
/// parameter or an attribute by keyword.
pub fn test_rename_of_names(mut session: SessionInfo) {
    let python = module_file("models/name_cases.py");
    let package = module_file("models/name_package/__init__.py");
    let implementation = module_file("models/name_package/implementation.py");
    let stars = module_file("models/name_stars.py");
    let places_uses = module_file("models/name_places_uses.py");
    let cases: &[(&String, &str, u32, &str, &[&str])] = &[
        (&implementation, "class NameThing", 7, "NewThing", &[
            r#"name_cases.py: return NameAlias().thing(), name_alias_function(name_arg=1), name_package.NewThing, star_text"#,
            r#"__init__.py: from .implementation import NewThing, NewThing as NameAlias, name_function as name_alias_function"#,
            r#"implementation.py: class NewThing:"#,
            r#"name_places.py: from .name_package.implementation import NewThing as PlacesThing"#,
        ]),
        (&package, "NameAlias", 1, "NewAlias", &[
            r#"name_cases.py: from .name_package import NewAlias, name_alias_function"#,
            r#"name_cases.py: return NewAlias().thing(), name_alias_function(name_arg=1), name_package.NameThing, star_text"#,
            r#"__init__.py: from .implementation import NameThing, NameThing as NewAlias, name_function as name_alias_function"#,
            r#"name_places_uses.py: from .name_package import NewAlias"#,
            r#"name_places_uses.py: return NewAlias(), name_package.NewAlias"#,
        ]),
        (&python, "NameAlias()", 9, "NewAlias", &[
            r#"name_cases.py: from .name_package import NewAlias, name_alias_function"#,
            r#"name_cases.py: return NewAlias().thing(), name_alias_function(name_arg=1), name_package.NameThing, star_text"#,
            r#"__init__.py: from .implementation import NameThing, NameThing as NewAlias, name_function as name_alias_function"#,
            r#"name_places_uses.py: from .name_package import NewAlias"#,
            r#"name_places_uses.py: return NewAlias(), name_package.NewAlias"#,
        ]),
        (&places_uses, "import NameAlias\n", 8, "NewAlias", &[
            r#"name_cases.py: from .name_package import NewAlias, name_alias_function"#,
            r#"name_cases.py: return NewAlias().thing(), name_alias_function(name_arg=1), name_package.NameThing, star_text"#,
            r#"__init__.py: from .implementation import NameThing, NameThing as NewAlias, name_function as name_alias_function"#,
            r#"name_places_uses.py: from .name_package import NewAlias"#,
            r#"name_places_uses.py: return NewAlias(), name_package.NewAlias"#,
        ]),
        (&places_uses, "name_package.NameAlias", 13, "NewAlias", &[
            r#"name_cases.py: from .name_package import NewAlias, name_alias_function"#,
            r#"name_cases.py: return NewAlias().thing(), name_alias_function(name_arg=1), name_package.NameThing, star_text"#,
            r#"__init__.py: from .implementation import NameThing, NameThing as NewAlias, name_function as name_alias_function"#,
            r#"name_places_uses.py: from .name_package import NewAlias"#,
            r#"name_places_uses.py: return NewAlias(), name_package.NewAlias"#,
        ]),
        (&places_uses, "return NameAlias(), ", 8, "NewAlias", &[
            r#"name_cases.py: from .name_package import NewAlias, name_alias_function"#,
            r#"name_cases.py: return NewAlias().thing(), name_alias_function(name_arg=1), name_package.NameThing, star_text"#,
            r#"__init__.py: from .implementation import NameThing, NameThing as NewAlias, name_function as name_alias_function"#,
            r#"name_places_uses.py: from .name_package import NewAlias"#,
            r#"name_places_uses.py: return NewAlias(), name_package.NewAlias"#,
        ]),
        (&python, "name_alias_function(", 1, "new_alias", &[
            r#"name_cases.py: from .name_package import NameAlias, new_alias"#,
            r#"name_cases.py: return NameAlias().thing(), new_alias(name_arg=1), name_package.NameThing, star_text"#,
            r#"__init__.py: from .implementation import NameThing, NameThing as NameAlias, name_function as new_alias"#,
        ]),
        (&implementation, "def name_function", 5, "new_function", &[
            r#"__init__.py: from .implementation import NameThing, NameThing as NameAlias, new_function as name_alias_function"#,
            r#"implementation.py: def new_function(name_arg=1):"#,
            r#"name_places_uses.py: from .name_package.implementation import new_function as places_function"#,
        ]),
        (&implementation, "name_arg=1", 1, "new_arg", &[
            r#"name_cases.py: return NameAlias().thing(), name_alias_function(new_arg=1), name_package.NameThing, star_text"#,
            r#"implementation.py: def name_function(new_arg=1):"#,
            r#"implementation.py: return new_arg"#,
        ]),
        (&stars, "star_text", 1, "new_text", &[
            r#"name_cases.py: return NameAlias().thing(), name_alias_function(name_arg=1), name_package.NameThing, new_text"#,
            r#"name_cases.py: @api.depends_context(*(['lang'] if new_text else ['uid'] or ['lang']))"#,
            r#"name_cases.py: def use_in_decorated(self, name_default=new_text or new_text):"#,
            r#"name_stars.py: new_text = 'a'"#,
        ]),
        (&stars, "star_name", 1, "new_name", &[
            r#"name_stars.py: new_name = 1"#,
        ]),
        (&python, "star_name = 1", 1, "new_name", &[
            r#"name_cases.py: new_name = 1"#,
            r#"name_cases.py: unknown.name_method = new_name"#,
        ]),
        (&stars, "def star_function", 5, "new_function", &[
            r#"name_cases.py: other.name_method(name_param=new_function(star_arg=3))"#,
            r#"name_places.py: from .name_stars import new_function as places_star"#,
            r#"name_places_uses.py: from .name_stars import new_function as places_star"#,
            r#"name_stars.py: def new_function(star_arg=1):"#,
        ]),
        (&stars, "star_arg", 1, "new_arg", &[
            r#"name_cases.py: other.name_method(name_param=star_function(new_arg=3))"#,
            r#"name_places.py: return places_star(new_arg=1)"#,
            r#"name_stars.py: def star_function(new_arg=1):"#,
            r#"name_stars.py: return new_arg"#,
        ]),
        (&python, "class NameModel", 7, "NewModel", &[
            r#"name_cases.py: class NewModel(models.Model):"#,
            r#"name_cases.py: def use_names(self, other: NewModel, unknown: Any):"#,
        ]),
        (&python, "name_param=1", 1, "new_param", &[
            r#"name_cases.py: def name_method(self, new_param=1):"#,
            r#"name_cases.py: return new_param"#,
            r#"name_cases.py: self.name_method(new_param=2)"#,
            r#"name_cases.py: other.name_method(new_param=star_function(star_arg=3))"#,
            r#"name_cases.py: return self.name_method(new_param=name_default)"#,
            r#"name_cases.py: def name_method(self, new_param=1):"#,
            r#"name_cases.py: return super().name_method(new_param=new_param)"#,
        ]),
        (&python, "name_param=2", 1, "new_param", &[
            r#"name_cases.py: def name_method(self, new_param=1):"#,
            r#"name_cases.py: return new_param"#,
            r#"name_cases.py: self.name_method(new_param=2)"#,
            r#"name_cases.py: other.name_method(new_param=star_function(star_arg=3))"#,
            r#"name_cases.py: return self.name_method(new_param=name_default)"#,
            r#"name_cases.py: def name_method(self, new_param=1):"#,
            r#"name_cases.py: return super().name_method(new_param=new_param)"#,
        ]),
        (&python, "name_size)", 1, "new_size", &[
            r#"name_cases.py: def __init__(self, new_size):"#,
            r#"name_cases.py: self.name_size = new_size"#,
            r#"name_cases.py: return cls(new_size=name_size)"#,
            r#"name_cases.py: NameChild(new_size=1).over(name_over=2)"#,
        ]),
        (&python, "cls, name_size", 6, "new_size", &[
            r#"name_cases.py: def build(cls, new_size):"#,
            r#"name_cases.py: return cls(name_size=new_size)"#,
        ]),
        (&python, "name_over=None", 1, "new_over", &[
            r#"name_cases.py: def over(self, new_over=None):"#,
            r#"name_cases.py: return new_over"#,
            r#"name_cases.py: def over(self, new_over=None):"#,
            r#"name_cases.py: return super().over(new_over=new_over)"#,
            r#"name_cases.py: NameChild(name_size=1).over(new_over=2)"#,
            r#"name_cases.py: base.over(new_over=3)"#,
        ]),
        (&python, "name_over=2", 1, "new_over", &[
            r#"name_cases.py: def over(self, new_over=None):"#,
            r#"name_cases.py: return new_over"#,
            r#"name_cases.py: def over(self, new_over=None):"#,
            r#"name_cases.py: return super().over(new_over=new_over)"#,
            r#"name_cases.py: NameChild(name_size=1).over(new_over=2)"#,
            r#"name_cases.py: base.over(new_over=3)"#,
        ]),
        (&python, "name_inner = None", 1, "new_inner", &[
            r#"name_cases.py: self.new_inner = None"#,
            r#"name_cases.py: return self.new_inner"#,
            r#"name_cases.py: case NameBase(new_inner=1, name_prop=2, STATIC_NAME=3):"#,
        ]),
        (&python, "def name_prop", 5, "new_prop", &[
            r#"name_cases.py: def new_prop(self):"#,
            r#"name_cases.py: case NameBase(name_inner=1, new_prop=2, STATIC_NAME=3):"#,
        ]),
        (&python, "STATIC_NAME = 1", 1, "NEW_NAME", &[
            r#"name_cases.py: NEW_NAME = 1"#,
            r#"name_cases.py: NEW_NAME = NEW_NAME = 2"#,
            r#"name_cases.py: case NameBase(name_inner=1, name_prop=2, NEW_NAME=3):"#,
        ]),
        (&python, "NAMES = ['a']", 1, "NEW_NAMES", &[
            r#"name_cases.py: NEW_NAMES = ['a']"#,
            r#"name_cases.py: NAMES_LEN = [len(NAMES) for _ in NEW_NAMES]"#,
            r#"name_cases.py: OTHER = NEW_NAMES = NEW_NAMES + ['b']"#,
        ]),
        (&python, "name_field: int", 1, "new_field", &[
            r#"name_cases.py: new_field: int = 0"#,
            r#"name_cases.py: replace(NameData(new_field=1), new_field=2)"#,
            r#"name_cases.py: return data.new_field"#,
            r#"name_cases.py: case NameData(new_field=1):"#,
        ]),
        (&python, "name_item: int", 1, "new_item", &[
            r#"name_cases.py: new_item: int"#,
            r#"name_cases.py: NameTuple(new_item=1)._replace(new_item=2)"#,
        ]),
        (&python, "name_field=2", 1, "new_field", &[
            r#"name_cases.py: new_field: int = 0"#,
            r#"name_cases.py: replace(NameData(new_field=1), new_field=2)"#,
            r#"name_cases.py: return data.new_field"#,
            r#"name_cases.py: case NameData(new_field=1):"#,
        ]),
    ];
    let mut wrong = vec![];
    for &(path, needle, delta, new, expected) in cases {
        let found = renamed_lines(&mut session, path, needle, delta, new);
        if found != expected {
            wrong.push(format!("{needle}:\n{}", found.join("\n")));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    // a module is a file, the attribute of an unknown object and the keyword of an unknown function are not known
    let content = std::fs::read_to_string(&python).unwrap();
    for (needle, delta) in [("from . import name_package", 15), ("unknown.name_method", 10)] {
        assert_not_renamed(&mut session, &python, position_of(&content, needle, 0, delta), needle);
    }
    // a branch that is not read: the names of its functions are its own
    let found = renamed_lines(&mut session, &python, "self, unread_arg", 7, "new_arg");
    assert_eq!(found, ["name_cases.py: def unread(self, new_arg):", "name_cases.py: return new_arg"]);
    let refused = |session: &mut SessionInfo, path: &str, position: Position| {
        let text_document_position = lsp_types::TextDocumentPositionParams { text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) }, position };
        let params = lsp_types::RenameParams { text_document_position, new_name: "zzz".to_string(), work_done_progress_params: Default::default() };
        odoo_ls_server::features::rename::RenameFeature::rename(session, params).is_none()
    };
    assert!(refused(&mut session, &python, position_of(&content, "def unread(self", 0, 5)), "a method that is not read");
    let values = module_file("models/value_cases.py");
    let content = std::fs::read_to_string(&values).unwrap();
    assert_not_renamed(&mut session, &values, position_of(&content, "dict(value_mark", 0, 6), "the keyword of an unknown function");
    assert!(refused(&mut session, &values, position_of(&content, "('xmllspword', 'Word')", 0, 3)), "a value spelled as a model");
}

/// Where a rename starts (a file, a text of it and an offset in it), the new name and the lines it gives.
type RenameOfPlaces<'a> = (&'a [(&'a String, &'a str, u32)], &'a str, &'a [&'a str]);

/// What names something in ways a name of Python, a field, a parameter or a model is named: each of these places is
/// edited with the declaration, and gives the same edits.
pub fn test_rename_of_places(mut session: SessionInfo) {
    let names = module_file("models/name_places.py");
    let uses = module_file("models/name_places_uses.py");
    let values = module_file("models/value_places.py");
    let orders = module_file("models/value_cases.py");
    let init = module_file("__init__.py");
    let manifest = module_file("__manifest__.py");
    let cases: &[RenameOfPlaces] = &[
        (&[(&names, "def places_hook", 5), (&manifest, "'places_hook'", 3), (&init, "import places_hook", 8), (&names, "['places_hook']", 3)], "new_hook", &[
            r#"__init__.py: from .models.name_places import new_hook"#,
            r#"__manifest__.py: 'post_init_hook': 'new_hook',"#,
            r#"name_places.py: __all__ = ['new_hook'] + ['PlacesBase']"#,
            r#"name_places.py: def new_hook(env):"#,
        ]),
        (&[(&init, "def init_place", 5), (&manifest, "'init_place'", 3)], "new_place", &[
            r#"__init__.py: def new_place(env, place_flag=False):"#,
            r#"__manifest__.py: 'uninstall_hook': 'new_place',"#,
        ]),
        (&[(&init, "def init_helper", 5), (&init, "return init_helper", 8)], "new_helper", &[
            r#"__init__.py: return new_helper(env, place_flag=place_flag)"#,
            r#"__init__.py: def new_helper(env, place_flag=True):"#,
        ]),
        (&[(&init, "place_flag=True", 1), (&init, "(env, place_flag=place", 7)], "new_flag", &[
            r#"__init__.py: return init_helper(env, new_flag=place_flag)"#,
            r#"__init__.py: def init_helper(env, new_flag=True):"#,
            r#"__init__.py: return new_flag"#,
        ]),
        (&[(&names, "class PlacesBase", 7), (&names, "bound='PlacesBase", 8), (&names, "\"PlacesBase | ", 2), (&names, "Union['PlacesBase", 8), (&names, "Optional['PlacesBase", 11)], "NewBase", &[
            r#"name_places.py: PlacesVar = TypeVar('PlacesVar', bound='NewBase')"#,
            r#"name_places.py: PlacesAlias: TypeAlias = "NewBase | None""#,
            r#"name_places.py: PlacesUnion = Union['NewBase', None]"#,
            r#"name_places.py: __all__ = ['places_hook'] + ['NewBase']"#,
            r#"name_places.py: class NewBase:"#,
            r#"name_places.py: class PlacesChild(NewBase, places_flag=True):"#,
            r#"name_places.py: def use(self, nested: "Optional['NewBase']") -> "List['PlacesChild']":"#,
        ]),
        (&[(&names, "places_flag=False", 1), (&names, "places_flag=True", 1)], "new_flag", &[
            r#"name_places.py: def __init_subclass__(cls, new_flag=False):"#,
            r#"name_places.py: cls.places_set = new_flag"#,
            r#"name_places.py: class PlacesChild(PlacesBase, new_flag=True):"#,
        ]),
        (&[(&names, "cls.places_set", 5), (&names, "'places_set'", 2)], "new_set", &[
            r#"name_places.py: cls.new_set = places_flag"#,
            r#"name_places.py: return getattr(self, 'new_set')"#,
        ]),
        (&[(&names, "places_one: int", 1), (&names, "places_one=1):", 1), (&names, "places_one=1, ", 1), (&names, "places_one=2", 1)], "new_one", &[
            r#"name_places.py: new_one: int"#,
            r#"name_places.py: case PlacesData(new_one=1):"#,
            r#"name_places.py: return replace(PlacesMore(new_one=1, places_two=2), new_one=2)"#,
        ]),
        (&[(&names, "places_id=None", 1), (&names, "int:places_id", 5), (&names, "return places_id", 8)], "new_id", &[
            r#"name_places.py: @http.route(['/places', '/places/<int:new_id>/<model("res.partner"):places_partner>'], type='http')"#,
            r#"name_places.py: def places(self, new_id=None, places_partner=None):"#,
            r#"name_places.py: return new_id, places_partner"#,
        ]),
        (&[(&names, "places_partner=None", 1), (&names, "):places_partner", 3)], "new_partner", &[
            r#"name_places.py: @http.route(['/places', '/places/<int:places_id>/<model("res.partner"):new_partner>'], type='http')"#,
            r#"name_places.py: def places(self, places_id=None, new_partner=None):"#,
            r#"name_places.py: return places_id, new_partner"#,
        ]),
        (&[(&names, "places_force=False", 1), (&names, "places_force=True", 1)], "new_force", &[
            r#"name_places.py: def places_prepare(self, new_force=False):"#,
            r#"name_places.py: return self.places_prepare(new_force=True)"#,
        ]),
        (&[(&names, "_name = 'xmllspplace", 10), (&names, "get('xmllspplace", 6), (&names, "or 'xmllspplace", 5)], "newplace", &[
            r#"name_places.py: _name = 'newplace'"#,
            r#"name_places.py: self.env.get('newplace')"#,
            r#"name_places.py: 'newplace' in self.env.registry"#,
            r#"name_places.py: self.env[other or 'newplace']"#,
            r#"name_places.py: self.env['ir.model']._get('newplace')"#,
            r#"name_places.py: return {'name': 'xmllspplace', 'res_model': 'newplace'}"#,
            r#"name_places.py: _inherit = 'newplace'"#,
        ]),
        (&[(&orders, "_name = 'xml_lsp.value.order", 12), (&uses, "'xml_lsp.value.order", 5)], "xml_lsp.value.new", &[
            r#"name_places_uses.py: return {'type': 'ir.actions.act_window', 'res_model': 'xml_lsp.value.new', 'name': 'x'}"#,
            r#"value_cases.py: order_id = fields.Many2one('xml_lsp.value.new')"#,
            r#"value_cases.py: _name = 'xml_lsp.value.new'"#,
            r#"value_cases.py: _inherits = {'xml_lsp.value.new': 'kept_id'}"#,
            r#"value_cases.py: kept_id = fields.Many2one('xml_lsp.value.new', required=True, ondelete='cascade')"#,
            r#"value_cases.xml: <field name="res_model">xml_lsp.value.new</field>"#,
            r#"value_cases.xml: <field name="model">xml_lsp.value.new</field>"#,
            r#"value_cases.xml: <field name="model">xml_lsp.value.new</field>"#,
            r#"value_cases.xml: <field name="model">xml_lsp.value.new</field>"#,
            r#"value_cases.xml: <field name="model_id" ref="model_xml_lsp_value_new"/>"#,
            r#"value_cases.xml: <field name="model_id">xml_lsp.value.new</field>"#,
            r#"value_cases.xml: <field name="field_id" ref="field_xml_lsp_value_new__value_mark"/>"#,
            r#"value_cases.xml: <record id="value_record" model="xml_lsp.value.new">"#,
            r#"value_cases.xml: <delete model="xml_lsp.value.new" search="[('value_mark', '=', 'value_mark')]"/>"#,
            r#"value_cases.xml: <function model="xml_lsp.value.new" name="act_value">"#,
            r#"value_cases.xml: <value model="xml_lsp.value.new" search="[('value_mark', '=', 1)]"/>"#,
            r#"value_cases.xml: <field name="model">xml_lsp.value.new</field>"#,
        ]),
        (&[(&names, "name_stars as places_module", 15), (&uses, "import places_module", 8)], "new_module", &[
            r#"name_places.py: from . import name_stars as new_module"#,
            r#"name_places_uses.py: from .name_places import new_module"#,
            r#"name_places_uses.py: return places_star, places_function, new_module"#,
        ]),
        (&[(&names, "as places_star", 4)], "new_star", &[
            r#"name_places.py: from .name_stars import star_function as new_star"#,
            r#"name_places.py: return new_star(star_arg=1)"#,
        ]),
        (&[(&uses, "as places_star", 4)], "new_star", &[
            r#"name_places_uses.py: from .name_stars import star_function as new_star"#,
            r#"name_places_uses.py: return new_star, places_function, places_module"#,
        ]),
        (&[(&uses, "as places_function", 4)], "new_function", &[
            r#"name_places_uses.py: from .name_package.implementation import name_function as new_function"#,
            r#"name_places_uses.py: return places_star, new_function, places_module"#,
        ]),
        (&[(&names, "NameThing as Places", 1)], "NewThing", &[
            r#"name_cases.py: return NameAlias().thing(), name_alias_function(name_arg=1), name_package.NewThing, star_text"#,
            r#"__init__.py: from .implementation import NewThing, NewThing as NameAlias, name_function as name_alias_function"#,
            r#"implementation.py: class NewThing:"#,
            r#"name_places.py: from .name_package.implementation import NewThing as PlacesThing"#,
        ]),
        (&[(&uses, "name_function as", 1)], "NewThing", &[
            r#"__init__.py: from .implementation import NameThing, NameThing as NameAlias, NewThing as name_alias_function"#,
            r#"implementation.py: def NewThing(name_arg=1):"#,
            r#"name_places_uses.py: from .name_package.implementation import NewThing as places_function"#,
        ]),
        (&[(&values, "place_mark = ", 1), (&values, "[('place_mark', '=', place_code),", 4), (&values, "(\\'place_mark", 5), (&values, "Command.create({'place_mark': 1", 18)], "new_mark", &[
            r#"value_places.py: new_mark = fields.Char()"#,
            r#"value_places.py: line_ids = fields.One2many('xml_lsp.place.line', 'order_id', domain="[('new_mark', '=', place_code),""#,
            r#"value_places.py: " ('new_mark', '!=', False)]")"#,
            r#"value_places.py: more_ids = fields.One2many('xml_lsp.place.line', 'order_id', domain='[(\'new_mark\', \'=\', place_code)]')"#,
            r#"value_places.py: self.create({'line_ids': [Command.clear()] + [Command.create({'new_mark': 1})], **({'place_code': 1} if flag else {})})"#,
            r#"value_places.py: self.line_ids = [Command.create({'new_mark': 'place_mark'})] if flag else [(0, 0, {'new_mark': 1})]"#,
            r#"value_places.py: self.env['xml_lsp.place.line']._read_group([], ['new_mark'], [], having=[('place_total:sum', '>', 1)])"#,
        ]),
        (&[(&values, "place_code = ", 1), (&values, "{'place_code': 2}", 3), (&values, "place_code),", 1), (&values, "place_code)]'", 1)], "new_code", &[
            r#"value_places.py: new_code = fields.Char()"#,
            r#"value_places.py: line_ids = fields.One2many('xml_lsp.place.line', 'order_id', domain="[('place_mark', '=', new_code),""#,
            r#"value_places.py: more_ids = fields.One2many('xml_lsp.place.line', 'order_id', domain='[(\'place_mark\', \'=\', new_code)]')"#,
            r#"value_places.py: self.create({'new_code': 1} if flag else {'new_code': 2})"#,
            r#"value_places.py: self.create([{'new_code': 'place_code'}] + [*([{'new_code': 3}] if flag else [])])"#,
            r#"value_places.py: self.create({'line_ids': [Command.clear()] + [Command.create({'place_mark': 1})], **({'new_code': 1} if flag else {})})"#,
            r#"value_places.py: self.write(values={'new_code': 1})"#,
            r#"value_places.py: self.assertRecordValues(self.env['xml_lsp.place.order'].search([]), [{'new_code': 'place_code'}])"#,
        ]),
        (&[(&values, "place_total = ", 1), (&values, "'place_total:sum", 3)], "new_total", &[
            r#"value_places.py: new_total = fields.Integer()"#,
            r#"value_places.py: self.env['xml_lsp.place.line']._read_group([], ['place_mark'], [], having=[('new_total:sum', '>', 1)])"#,
        ]),
        (&[(&values, "place_definition = ", 1), (&values, ".place_definition'", 3)], "new_definition", &[
            r#"value_places.py: new_definition = fields.PropertiesDefinition()"#,
            r#"value_places.py: place_properties = fields.Properties(definition='place_parent_id.new_definition')"#,
        ]),
        (&[(&values, "place_model = ", 1), (&values, "='place_model'", 3)], "new_model", &[
            r#"value_places.py: new_model = fields.Char()"#,
            r#"value_places.py: place_res_id = fields.Many2oneReference(model_field='new_model')"#,
        ]),
    ];
    let mut wrong = vec![];
    for &(starts, new, expected) in cases {
        for &(path, needle, delta) in starts {
            let found = renamed_lines(&mut session, path, needle, delta, new);
            if found != expected {
                wrong.push(format!("{needle}:\n{}", found.join("\n")));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// What the views, the data files and the security files name: elements of the base view of an extension (in the order
/// of the document, with what the extensions between put in it), generated XML ids, codes of sequences.
pub fn test_rename_of_view_places(mut session: SessionInfo) {
    let models = module_file("models/view_places.py");
    let uses = module_file("models/view_places_uses.py");
    let views = module_file("views/view_places.xml");
    let lines = module_file("data/xml_lsp.vp.line.csv");
    let cases: &[RenameOfPlaces] = &[
        (&[(&models, "vp_mark = fields.Char()\n    vp_state", 1), (&views, "vp_mark\" class=\"base\"", 1), (&views, "record.vp_mark", 8), (&lines, "doc_id/vp_mark", 8)], "new_mark", &[
            r#"xml_lsp.vp.line.csv: id,doc_id/line_ids/vp_mark,doc_id/new_mark"#,
            r#"view_places.py: new_mark = fields.Char()"#,
            r#"view_places.py: self._read_group([], ['new_mark'], ['id:count'], order='new_mark desc')"#,
            r#"view_places.py: self.export_data(['new_mark', 'line_ids/vp_mark'])"#,
            r#"view_places.py: return self.search(Domain('new_mark', '=', 1) & Domain('line_ids', 'any', [('vp_mark', '=', 2)]))"#,
            r#"view_places.xml: <field name="new_mark" class="base"/>"#,
            r#"view_places.xml: <field name="name" filename="new_mark" options="{'currency_field': 'new_mark', 'mode': 'vp_mark'}"/>"#,
            r#"view_places.xml: <xpath expr="//sheet/field[@name='new_mark']" position="after"><field name="new_mark" class="in the sheet"/></xpath>"#,
            r#"view_places.xml: <xpath expr="//sheet/button[@name='vp_act']" position="attributes"><attribute name="invisible">new_mark</attribute></xpath>"#,
            r#"view_places.xml: <xpath expr="//field[@name='line_ids']" position="before"><div class="added"><field name="new_mark" class="before the lines"/></div></xpath>"#,
            r#"view_places.xml: <xpath expr="//field[@name='new_mark']" position="after"><field name="new_mark" class="by the one before the lines"/></xpath>"#,
            r#"view_places.xml: <xpath expr="//div[hasclass('wrapped')]/field[@name='name']" position="after"><field name="new_mark" class="by the wrapped one"/></xpath>"#,
            r#"view_places.xml: <xpath expr="//field[@name='new_mark']" position="after"><field name="new_mark" class="by the one of the sheet, the lines are moved"/></xpath>"#,
            r#"view_places.xml: <field name="new_mark" class="of the list"/>"#,
            r#"view_places.xml: <xpath expr="//list/field[@name='new_mark']" position="after"><field name="new_mark" class="by one of the list"/></xpath>"#,
            r#"view_places.xml: <kanban quick_create_view="module_xml_lsp.vp_form"><templates><t t-name="card"><field name="new_mark" class="of a card"/></t></templates></kanban>"#,
            r#"view_places.xml: <xpath expr="//t[@t-name='card']" position="inside"><t t-if="record.new_mark.raw_value"/></xpath>"#,
            r#"view_places.xml: <field name="new_mark" position="after"><t t-if="record['new_mark'].raw_value"/></field>"#,
            r#"view_places.xml: <field name="sort">["new_mark desc", "id"]</field>"#,
            r#"view_places.xml: <field name="field_id" ref="field_xml_lsp_vp_doc__new_mark"/>"#,
            r#"view_places.xml: <value eval="{'new_mark': 'of the function'}"/>"#,
        ]),
        (&[(&models, "vp_mark = fields.Char()\n    doc_id", 1), (&views, "vp_mark\" class=\"base of lines\"", 1), (&lines, "line_ids/vp_mark", 10)], "new_mark", &[
            r#"xml_lsp.vp.line.csv: id,doc_id/line_ids/new_mark,doc_id/vp_mark"#,
            r#"view_places.py: self.export_data(['vp_mark', 'line_ids/new_mark'])"#,
            r#"view_places.py: return self.search(Domain('vp_mark', '=', 1) & Domain('line_ids', 'any', [('new_mark', '=', 2)]))"#,
            r#"view_places.py: new_mark = fields.Char()"#,
            r#"view_places.py: return self.new_mark"#,
            r#"view_places.xml: <list><field name="new_mark" class="base of lines"/><button name="vp_act" type="object" class="base of lines"/></list>"#,
            r#"view_places.xml: <xpath expr="//field[@name='new_mark']" position="after"><field name="new_mark" class="by the first one, of lines"/></xpath>"#,
            r#"view_places.xml: <field name="new_mark" position="after"><field name="new_mark" class="by a located one, of lines"/></field>"#,
            r#"view_places.xml: <xpath expr="//button[@name='vp_act']" position="after"><field name="new_mark" class="by a button of lines"/></xpath>"#,
            r#"view_places.xml: <group name="in_lines" position="inside"><field name="new_mark" class="by a group of lines"/></group>"#,
            r#"view_places.xml: <xpath expr="//field[@name='new_mark']" position="after"><field name="new_mark" class="by the first one again, of lines"/></xpath>"#,
            r#"view_places.xml: <groupby name="line_id"><field name="new_mark" class="of the groups"/></groupby>"#,
            r#"view_places.xml: <xpath expr="//groupby[@name='line_id']/field[@name='new_mark']" position="after"><field name="new_mark" class="by one of the groups"/></xpath>"#,
            r#"view_places.xml: <field name="line_ids" eval="[(0, 0, {'new_mark': 'of a line'}), Command.create({'new_mark': 'of a line too'})]"/>"#,
        ]),
        (&[(&models, "vp_act(self):\n        self.env", 1), (&views, "vp_act\" type=\"object\" class=\"base\"", 1)], "new_act", &[
            r#"view_places.py: def new_act(self):"#,
            r#"view_places.xml: <button name="new_act" type="object" class="base"/>"#,
            r#"view_places.xml: <xpath expr="//sheet/button[@name='new_act']" position="attributes"><attribute name="invisible">vp_mark</attribute></xpath>"#,
            r#"view_places.xml: <list action="new_act" type="object">"#,
        ]),
        (&[(&models, "vp_act(self):\n        return Command", 1), (&views, "vp_act\" type=\"object\" class=\"base of", 1)], "new_act", &[
            r#"view_places.py: def new_act(self):"#,
            r#"view_places.xml: <list><field name="vp_mark" class="base of lines"/><button name="new_act" type="object" class="base of lines"/></list>"#,
            r#"view_places.xml: <xpath expr="//button[@name='new_act']" position="after"><field name="vp_mark" class="by a button of lines"/></xpath>"#,
            r#"view_places.xml: <footer position="inside"><button name="new_act" type="object" class="in a footer of lines"/></footer>"#,
        ]),
        (&[(&models, "vp_mixed = ", 1)], "new_mixed", &[
            r#"view_places.py: new_mixed = fields.Char()"#,
            r#"view_places.py: return self.new_mixed"#,
            r#"view_places.xml: <field name="condition" ref="field_xml_lsp_vp_doc__new_mixed"/>"#,
        ]),
        (&[(&models, "vp_state = ", 1)], "new_state", &[
            "uk.po: #: model:ir.model.fields.selection,name:module_xml_lsp.selection__xml_lsp_vp_doc__new_state__draft",
            r#"view_places.py: new_state = fields.Selection([('draft', 'Draft')])"#,
            r#"view_places.xml: <field name="json_value" eval="ref('selection__xml_lsp_vp_doc__new_state__draft')"/>"#,
        ]),
        (&[(&models, "_compute_vp(", 1), (&uses, "'_compute_vp'", 1)], "_compute_new", &[
            r#"view_places.py: def _compute_new(self):"#,
            r#"view_places_uses.py: vp_more = fields.Char(compute='_compute_new', search="_compute_new")"#,
        ]),
        (&[(&models, "_name = 'xml_lsp.vp.doc'", 12), (&views, "res_model\">xml_lsp.vp.doc", 14)], "xml_lsp.vp.new", &[
            "uk.po: #: model:ir.model.fields.selection,name:module_xml_lsp.selection__xml_lsp_vp_new__vp_state__draft",
            r#"view_places.py: _name = 'xml_lsp.vp.new'"#,
            r#"view_places.py: doc_id = fields.Many2one('xml_lsp.vp.new')"#,
            r#"view_places_uses.py: _inherit = 'xml_lsp.vp.new'"#,
            r#"view_places.xml: <field name="res_model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="model_id">xml_lsp.vp.new</field>"#,
            r#"view_places.xml: <field name="field_id" ref="field_xml_lsp_vp_new__vp_mark"/>"#,
            r#"view_places.xml: <field name="json_value" eval="ref('selection__xml_lsp_vp_new__vp_state__draft')"/>"#,
            r#"view_places.xml: <field name="condition" ref="field_xml_lsp_vp_new__vp_mixed"/>"#,
            r#"view_places.xml: <record id="vp_doc" model="xml_lsp.vp.new">"#,
            r#"view_places.xml: <function model="xml_lsp.vp.new" name="write">"#,
            r#"view_places.xml: <record id="vp-dash" model="xml_lsp.vp.new"><field name="line_id" ref="vp-dash"/></record>"#,
        ]),
        (&[(&models, "_name = 'module_xml_lsp.vp_same", 12), (&models, "env['module_xml_lsp.vp_same", 12)], "module_xml_lsp.vp_new", &[
            r#"view_places.py: _name = 'module_xml_lsp.vp_new'"#,
            r#"view_places.py: return self.env.ref('module_xml_lsp.vp_same'), self.env['module_xml_lsp.vp_new']"#,
            r#"view_places.xml: <record id="vp_same" model="module_xml_lsp.vp_new"/>"#,
        ]),
        (&[(&views, "id=\"vp_same", 5), (&models, "ref('module_xml_lsp.vp_same", 22)], "vp_new", &[
            r#"view_places.py: return self.env.ref('module_xml_lsp.vp_new'), self.env['module_xml_lsp.vp_same']"#,
            r#"view_places.xml: <record id="vp_new" model="module_xml_lsp.vp_same"/>"#,
        ]),
        (&[(&views, "id=\"vp_action", 5), (&views, "name=\"%(vp_action", 9), (&views, "env.ref('module_xml_lsp.vp_action", 28)], "vp_new", &[
            r#"view_places.xml: <record id="vp_new" model="ir.actions.act_window">"#,
            r#"view_places.xml: <!-- <button name="%(vp_new)d" type="action"/> -->"#,
            r#"view_places.xml: <button name="module_xml_lsp.vp_new" type="action"/>"#,
            r#"view_places.xml: <t t-if="env.user.has_group('module_xml_lsp.vp_group')"><t t-out="env.ref('module_xml_lsp.vp_new').id"/></t>"#,
        ]),
        (&[(&views, "id=\"vp-dash", 5), (&views, "ref=\"vp-dash", 6)], "vp-new", &[
            r#"view_places.xml: <record id="vp-new" model="xml_lsp.vp.doc"><field name="line_id" ref="vp-new"/></record>"#,
        ]),
        (&[(&views, "id=\"vp_group", 5), (&views, "has_group('module_xml_lsp.vp_group", 30)], "vp_new", &[
            r#"view_places.xml: <t t-if="env.user.has_group('module_xml_lsp.vp_new')"><t t-out="env.ref('module_xml_lsp.vp_action').id"/></t>"#,
            r#"view_places.xml: <record id="vp_new" model="res.groups"><field name="name">Group</field></record>"#,
        ]),
        (&[(&views, "id=\"vp_form\"", 5), (&views, "quick_create_view=\"module_xml_lsp.vp_form", 40)], "vp_new", &[
            r#"view_places.xml: <record id="vp_new" model="ir.ui.view">"#,
            r#"view_places.xml: <field name="inherit_id" ref="vp_new"/>"#,
            r#"view_places.xml: <kanban quick_create_view="module_xml_lsp.vp_new"><templates><t t-name="card"><field name="vp_mark" class="of a card"/></t></templates></kanban>"#,
        ]),
    ];
    let mut wrong = vec![];
    for &(starts, new, expected) in cases {
        for &(path, needle, delta) in starts {
            let mut found = renamed_lines(&mut session, path, needle, delta, new);
            // the accesses are of Odoo 20
            let access: Vec<String> = found.extract_if(.., |line| line.starts_with("ir.access.csv")).collect();
            let of_version = match new {
                _ if session.sync_odoo.version < (19, 4) => "",
                "new_mark" if expected.iter().any(|line| line.contains("base of lines")) => "",
                "new_mark" => r#"ir.access.csv: vp_access,access,xml_lsp.vp.doc,base.group_user,ru,"[('new_mark', '=', 1)]""#,
                "xml_lsp.vp.new" => r#"ir.access.csv: vp_access,access,xml_lsp.vp.new,base.group_user,ru,"[('vp_mark', '=', 1)]""#,
                _ => "",
            };
            if access.join("\n") != of_version {
                wrong.push(format!("{needle}:\n{}", access.join("\n")));
            }
            if found != expected {
                wrong.push(format!("{needle}:\n{}", found.join("\n")));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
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
    let method_line = line_of(&content, "def action_confirm");
    let function_name = definition_targets(&mut session, &data, position_of(&data_content, r#"name="action_confirm""#, 0, 7));
    assert_eq!(function_name, vec![("xml_lsp_thing.py".to_string(), method_line)], "definition of <function name>");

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

/// `(file name, line)` of the targets of go-to-definition for a gettext reference, sorted.
fn po_definition_links(session: &mut SessionInfo, path: &str, position: Position) -> Vec<lsp_types::LocationLink> {
    let params = lsp_types::GotoDefinitionParams {
        text_document_position_params: lsp_types::TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    };
    match Odoo::handle_goto_definition(session, params).expect("definition") {
        Some(lsp_types::GotoDefinitionResponse::Link(links)) => links,
        Some(lsp_types::GotoDefinitionResponse::Array(locs)) => locs
            .into_iter()
            .map(|loc| lsp_types::LocationLink {
                origin_selection_range: None,
                target_uri: loc.uri,
                target_selection_range: loc.range,
                target_range: loc.range,
            })
            .collect(),
        Some(lsp_types::GotoDefinitionResponse::Scalar(loc)) => vec![lsp_types::LocationLink {
            origin_selection_range: None,
            target_uri: loc.uri,
            target_selection_range: loc.range,
            target_range: loc.range,
        }],
        None => vec![],
    }
}

fn po_definition_targets(session: &mut SessionInfo, path: &str, position: Position) -> Vec<(String, u32)> {
    let mut targets: Vec<_> = po_definition_links(session, path, position)
        .iter()
        .map(|link| (link.target_uri.as_str().rsplit('/').next().unwrap().to_string(), link.target_range.start.line))
        .collect();
    targets.sort();
    targets.dedup();
    targets
}

/// A gettext catalogue (`#: model:`/`#: code:` references) leads to the field, the model, the XML record or the
/// line of the source it names, also before the file is opened.
pub fn test_po_navigation(mut session: SessionInfo) {
    let python = module_file("models/xml_lsp_thing.py");
    let python_content = std::fs::read_to_string(&python).unwrap();
    let views = module_file("views/xml_lsp_views.xml");
    let views_content = std::fs::read_to_string(&views).unwrap();
    let po = module_file("i18n/uk.po");
    let po_content = std::fs::read_to_string(&po).unwrap();
    Odoo::handle_did_open(&mut session, lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem {
            uri: FileMgr::pathname2uri(&po),
            language_id: "po".to_string(),
            version: 1,
            text: po_content.clone(),
        },
    });
    let name_line = line_of(&python_content, "    name = fields.Char()");
    let class_line = line_of(&python_content, "class XmlLspThing(");
    let compute_line = line_of(&python_content, "    def _compute_total");
    let places = module_file("models/view_places.py");
    let places_content = std::fs::read_to_string(&places).unwrap();
    let selection_line = line_of(&places_content, "    vp_state = fields.Selection");
    let action_line = line_of(&views_content, r#"<record id="thing_action""#);
    let view_line = line_of(&views_content, r#"<record id="thing_form""#);
    let py = "xml_lsp_thing.py".to_string();
    let views_file = "xml_lsp_views.xml".to_string();
    let cases = [
        ("module_xml_lsp.field_xml_lsp_thing__name", (py.clone(), name_line)),
        ("module_xml_lsp.model_xml_lsp_thing", (py.clone(), class_line)),
        ("module_xml_lsp.thing_action", (views_file.clone(), action_line)),
        ("module_xml_lsp.thing_form", (views_file.clone(), view_line)),
        ("module_xml_lsp.selection__xml_lsp_vp_doc__vp_state__draft", ("view_places.py".to_string(), selection_line)),
        ("code:addons/module_xml_lsp/models/xml_lsp_thing.py:8", (py.clone(), name_line)),
        ("code:addons/module_xml_lsp/models/xml_lsp_thing.py:0", (py.clone(), 0)),
    ];
    for (needle, expected) in cases {
        let position = position_of(&po_content, needle, 0, 3);
        assert_eq!(po_definition_targets(&mut session, &po, position), vec![expected], "definition of {needle}");
    }
    let position = position_of(&po_content, "module_xml_lsp.thing_action", 0, 3);
    let origin = po_definition_links(&mut session, &po, position)[0].origin_selection_range.expect("origin range");
    assert_eq!(origin.start.line, position.line, "the origin is the reference token");
    // several references on one `#:` line: each token leads to its own source
    for (needle, delta, expected) in [
        ("py:8 code:addons", 0, (py.clone(), name_line)),
        ("xml_lsp_thing.py:15", 3, (py.clone(), compute_line)),
    ] {
        let position = position_of(&po_content, needle, 0, delta);
        assert_eq!(po_definition_targets(&mut session, &po, position), vec![expected], "definition of {needle}");
    }
    // a line that names nothing (a message, not a `#:` reference)
    let position = position_of(&po_content, "msgid \"Name\"", 0, 3);
    assert!(po_definition_targets(&mut session, &po, position).is_empty(), "nothing on a message line");

    // a `.pot` that is not opened is read from disk
    let pot = module_file("i18n/module_xml_lsp.pot");
    let pot_content = std::fs::read_to_string(&pot).unwrap();
    let position = position_of(&pot_content, "code:addons/module_xml_lsp/models/xml_lsp_thing.py:15", 0, 3);
    assert_eq!(po_definition_targets(&mut session, &pot, position), vec![(py, compute_line)], "definition of a .pot code reference");
}

/// The rename of a model, a field or an XML id also changes the `#:` comments of the gettext catalogues that name it, and
/// nothing else of them: not the messages, not the ids of a model or a field whose name only starts like it.
pub fn test_rename_in_gettext(mut session: SessionInfo) {
    let in_po = |lines: Vec<String>| lines.into_iter().filter(|line| line.starts_with("uk.po: ")).collect::<Vec<_>>();
    let thing = module_file("models/xml_lsp_thing.py");
    let places = module_file("models/view_places.py");
    let views = module_file("views/xml_lsp_views.xml");
    assert_eq!(
        in_po(renamed_lines(&mut session, &thing, "_name = 'xml_lsp.thing'", 10, "xml_lsp.item")),
        [
            "uk.po: #: model:ir.model.fields,field_description:module_xml_lsp.field_xml_lsp_item__name",
            "uk.po: #: model:ir.model,name:module_xml_lsp.model_xml_lsp_item",
            "uk.po: #: model:xml_lsp.item,name:module_xml_lsp.thing_1",
        ],
        "rename of a model"
    );
    assert_eq!(
        in_po(renamed_lines(&mut session, &thing, "    name = fields.Char()", 5, "title")),
        [
            "uk.po: #: model:ir.model.fields,field_description:module_xml_lsp.field_xml_lsp_thing__title",
            "uk.po: #: model:xml_lsp.thing,title:module_xml_lsp.thing_1",
        ],
        "rename of a field"
    );
    assert_eq!(
        in_po(renamed_lines(&mut session, &places, "    vp_state = fields.Selection", 5, "vp_stage")),
        ["uk.po: #: model:ir.model.fields.selection,name:module_xml_lsp.selection__xml_lsp_vp_doc__vp_stage__draft"],
        "rename of a selection field"
    );
    assert_eq!(
        in_po(renamed_lines(&mut session, &views, r#"<record id="thing_action""#, 13, "thing_window")),
        ["uk.po: #: model:ir.actions.act_window,name:module_xml_lsp.thing_window"],
        "rename of an XML id"
    );
    // a method has no translation of its own
    assert!(in_po(renamed_lines(&mut session, &thing, "def action_confirm", 6, "action_accept")).is_empty());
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

/// An alias that an import gives (`from .const import Foo as Al`) is renamed wherever Python reads it from that module:
/// imported under another name, in a function, in a class body and through the class, with a fallback, in a string
/// annotation; not the alias of the same class another file gives itself.
pub fn test_rename_of_aliases(mut session: SessionInfo) {
    let b = module_file("models/alias_b.py");
    let uses = module_file("models/alias_uses.py");
    let other = module_file("models/alias_other.py");
    let sub = module_file("models/alias_sub.py");
    let of_b: &[&str] = &[
        r#"alias_b.py: from .alias_const import AliasFoo as NewAl"#,
        r#"alias_b.py: return NewAl()"#,
        r#"alias_sub.py: return self.NewAl(), AliasSub.NewAl"#,
        r#"alias_uses.py: from .alias_b import NewAl as AliasOther"#,
        r#"alias_uses.py: from .alias_b import NewAl as AliasZ"#,
        r#"alias_uses.py: from .alias_b import NewAl"#,
        r#"alias_uses.py: return self.NewAl()"#,
        r#"alias_uses.py: from .alias_b import NewAl"#,
        r#"alias_uses.py: NewAl = None"#,
        r#"alias_uses.py: return NewAl()"#,
        r#"alias_uses.py: def typed(x: "alias_b.NewAl | None" = None):"#,
    ];
    let of_other: &[&str] = &[
        r#"alias_other.py: from .alias_const import AliasFoo as NewAl"#,
        r#"alias_other.py: return NewAl()"#,
    ];
    let cases: &[(&String, &str, u32, &[&str])] = &[
        (&b, "as AliasAl", 3, of_b),
        (&b, "return AliasAl", 7, of_b),
        (&uses, "AliasAl as AliasOther", 0, of_b),
        (&uses, "AliasAl as AliasZ", 0, of_b),
        (&uses, "import AliasAl\n\n    def m", 7, of_b),
        (&uses, "self.AliasAl", 5, of_b),
        (&uses, "return AliasAl()", 7, of_b),
        (&uses, "alias_b.AliasAl |", 8, of_b),
        (&other, "as AliasAl", 3, of_other),
        (&other, "return AliasAl", 7, of_other),
        // through a subclass in another file
        (&sub, "self.AliasAl", 5, of_b),
        (&sub, "AliasSub.AliasAl", 9, of_b),
    ];
    let mut wrong = vec![];
    for &(path, needle, delta, expected) in cases {
        let found = renamed_lines(&mut session, path, needle, delta, "NewAl");
        if found != expected {
            wrong.push(format!("{needle}:\n{}", found.join("\n")));
        }
    }
    // an alias imported in a class body and bound again there: `self.x` and `K.x` read the new binding
    let of_cal: &[&str] = &[
        r#"alias_b.py: from .alias_const import alias_func as new_cal"#,
        r#"alias_sub.py: from .alias_b import new_cal"#,
        r#"alias_sub.py: new_cal = staticmethod(new_cal)"#,
        r#"alias_sub.py: return self.new_cal(1), AliasRebound.new_cal(2)"#,
    ];
    for (path, needle, delta) in [(&b, "as alias_cal", 3), (&sub, "import alias_cal", 7), (&sub, "staticmethod(alias_cal", 13)] {
        let found = renamed_lines(&mut session, path, needle, delta, "new_cal");
        if found != of_cal {
            wrong.push(format!("{needle}:\n{}", found.join("\n")));
        }
    }
    // the strings of `Literal[...]` and the metadata of `Annotated[...]` are values; the type parameters of a `type`
    // statement are its own names
    let lit = module_file("models/lit_cases.py");
    for (needle, delta, new_name, expected) in [
        ("def lit_info", 4, "new_info", &[r#"lit_cases.py: def new_info():"#, r#"lit_cases.py: return new_info() and level"#][..]),
        ("LitT = int", 0, "NewT", &[r#"lit_cases.py: NewT = int"#, r#"lit_cases.py: def lit_first(items: list[NewT]) -> NewT:"#][..]),
    ] {
        let found = renamed_lines(&mut session, &lit, needle, delta, new_name);
        if found != expected {
            wrong.push(format!("{needle}:\n{}", found.join("\n")));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// Where Odoo puts what an extension of a view holds: a `<field>` spec is located by its name alone, whatever other
/// attributes it has; a field moved by a spec in an xpath on a subview is of the subview; the method an extension
/// sets with `<attribute name="action">` of a list of type object; the domains of `obj()` in `<value model eval>`.
/// A model declared by an `ir.model` record only is not renamed.
pub fn test_rename_of_view_specs(mut session: SessionInfo) {
    let models = module_file("models/view_specs.py");
    let views = module_file("views/view_specs.xml");
    let cases: &[RenameOfPlaces] = &[
        (&[(&models, "vs_mark = fields.Char()\n    vs_lmark", 1), (&views, "vs_mark\" class=\"base of lines", 1), (&views, "vs_mark\" invisible=\"1\" position=\"after", 1),
            (&views, "vs_mark\" class=\"by a spec with", 1), (&views, "vs_mark\" invisible=\"1\" position=\"replace", 1),
            (&views, "vs_mark\" class=\"order added", 1), (&views, "vs_mark\" position=\"attributes", 1)], "new_mark", &[
            r#"view_specs.py: new_mark = fields.Char()"#,
            r#"view_specs.xml: <list><field name="name"/><field name="new_mark" class="base of lines"/><field name="vs_lmark" class="base of lines"/></list>"#,
            r#"view_specs.xml: <field name="new_mark" invisible="1" position="after"><field name="new_mark" class="by a spec with other attributes, of lines"/></field>"#,
            r#"view_specs.xml: <field name="new_mark" invisible="1" position="replace"/>"#,
            r#"view_specs.xml: <field name="vs_mark" position="before"><field name="line_ids"><list><field name="new_mark" class="order added, of lines"/></list></field></field>"#,
            r#"view_specs.xml: <field name="new_mark" position="attributes"><attribute name="readonly">new_mark</attribute></field>"#,
            // a spec with no position puts what it holds inside the element it locates
            r#"view_specs.xml: <group name="vs_g"><field name="line_ids"><list><field name="new_mark" class="group added, of lines"/></list></field></group>"#,
            r#"view_specs.xml: <field name="new_mark" position="attributes"><attribute name="readonly">1</attribute></field>"#,
        ]),
        (&[(&models, "vs_mark = fields.Char()\n    line_ids", 1), (&views, "vs_mark\" class=\"base\"", 1), (&views, "vs_mark\" position=\"after", 1),
            (&views, "vs_mark\" class=\"by a spec after", 1), (&views, "'vs_mark', '=', 'x'", 1),
            (&views, "vs_mark\" class=\"order base", 1), (&views, "vs_mark\" position=\"before", 1), (&views, "'vs_mark', '=', 'z'", 1)], "new_mark", &[
            r#"view_specs.py: new_mark = fields.Char()"#,
            r#"view_specs.xml: <sheet><field name="new_mark" class="base"/></sheet>"#,
            r#"view_specs.xml: <field name="new_mark" position="after"><field name="new_mark" class="by a spec after the replaced one"/></field>"#,
            r#"view_specs.xml: <list><field name="new_mark" class="of the list"/></list>"#,
            r#"view_specs.xml: <list action="vs_open" type="object" create="0"><field name="new_mark" class="of the rows"/></list>"#,
            r#"view_specs.xml: <form><sheet><field name="new_mark" class="order base"/></sheet></form>"#,
            r#"view_specs.xml: <field name="new_mark" position="before"><field name="line_ids"><list><field name="vs_mark" class="order added, of lines"/></list></field></field>"#,
            r#"view_specs.xml: <form><sheet><group name="vs_g"/><field name="new_mark" class="group base"/></sheet></form>"#,
            r#"view_specs.xml: <list create="0"><field name="new_mark" class="of the later list"/></list>"#,
            r#"view_specs.xml: <record id="vs_doc" model="xml_lsp.vs.doc"><field name="new_mark">x</field></record>"#,
            r#"view_specs.xml: <value model="xml_lsp.vs.doc" eval="obj().search([('new_mark', '=', 'x')]).ids"/>"#,
            r#"view_specs.xml: <value eval="{'new_mark': 'y'}"/>"#,
            r#"view_specs.xml: <value model="xml_lsp.vs.doc" eval="obj().with_context(active_test=False).sudo().search([('new_mark', '=', 'z')]).ids"/>"#,
        ]),
        (&[(&models, "vs_lmark = ", 1), (&views, "vs_lmark\" class", 1), (&views, "vs_lmark\" position=\"move", 1)], "new_lmark", &[
            r#"view_specs.py: new_lmark = fields.Char()"#,
            r#"view_specs.xml: <list><field name="name"/><field name="vs_mark" class="base of lines"/><field name="new_lmark" class="base of lines"/></list>"#,
            r#"view_specs.xml: <xpath expr="//field[@name='line_ids']/list/field[@name='name']" position="after"><field name="new_lmark" position="move"/></xpath>"#,
        ]),
        (&[(&models, "def vs_open", 5), (&views, "action\">vs_open", 9), (&views, "action=\"vs_open\" type", 8), (&views, "action=\"vs_open\" position", 8)], "new_open", &[
            r#"view_specs.py: def new_open(self):"#,
            r#"view_specs.xml: <xpath expr="//list" position="attributes"><attribute name="type">object</attribute><attribute name="action">new_open</attribute></xpath>"#,
            r#"view_specs.xml: <list action="new_open" type="object" create="0"><field name="vs_mark" class="of the rows"/></list>"#,
            r#"view_specs.xml: <list action="new_open" position="attributes"><attribute name="create">1</attribute></list>"#,
        ]),
        (&[(&models, "def vs_close", 5), (&views, "action\">vs_close", 9)], "new_close", &[
            r#"view_specs.py: def new_close(self):"#,
            r#"view_specs.xml: <xpath expr="//list" position="attributes"><attribute name="action">new_close</attribute></xpath>"#,
        ]),
        // the type of the list is set by a later spec
        (&[(&models, "def vs_later", 5), (&views, "action\">vs_later", 9)], "new_later", &[
            r#"view_specs.py: def new_later(self):"#,
            r#"view_specs.xml: <xpath expr="//list" position="attributes"><attribute name="action">new_later</attribute></xpath>"#,
        ]),
    ];
    let rename = |session: &mut SessionInfo, path: &str, position: Position, new_name: &str| {
        let text_document_position = lsp_types::TextDocumentPositionParams { text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) }, position };
        let params = lsp_types::RenameParams { text_document_position, new_name: new_name.to_string(), work_done_progress_params: Default::default() };
        odoo_ls_server::features::rename::RenameFeature::rename(session, params)
    };
    // every place is checked before the test fails
    let mut wrong = vec![];
    for &(starts, new, expected) in cases {
        for &(path, needle, delta) in starts {
            let content = std::fs::read_to_string(path).unwrap();
            if rename(&mut session, path, position_of(&content, needle, 0, delta), new).is_none() {
                wrong.push(format!("{needle}: refused"));
                continue;
            }
            let found = renamed_lines(&mut session, path, needle, delta, new);
            if found != expected {
                wrong.push(format!("{needle}:\n{}", found.join("\n")));
            }
        }
    }
    // an edit of an earlier spec that keeps its size: the specs after it are read on the base it makes now
    let content = std::fs::read_to_string(&views).unwrap();
    let model_content = std::fs::read_to_string(&models).unwrap();
    let (doc_mark, line_mark) = (line_of(&model_content, "vs_mark = fields.Char()\n    line_ids"), line_of(&model_content, "vs_mark = fields.Char()\n    vs_lmark"));
    let second = "vs_mark\" position=\"attributes\"><attribute name=\"readonly\">vs_mark";
    let first = "<field name=\"vs_mark\" position=\"before\"><field name=\"line_ids\">";
    let uri = FileMgr::pathname2uri(&views);
    Odoo::handle_did_open(&mut session, lsp_types::DidOpenTextDocumentParams {
        text_document: lsp_types::TextDocumentItem { uri: uri.clone(), language_id: S!("xml"), version: 1, text: content.clone() },
    });
    for (version, text, expected) in [
        (2, content.clone(), line_mark),
        (3, content.replacen(first, &first.replace("vs_mark", "vs_xxxx"), 1), doc_mark),
        (4, content.clone(), line_mark),
    ] {
        Odoo::handle_did_change(&mut session, lsp_types::DidChangeTextDocumentParams {
            text_document: lsp_types::VersionedTextDocumentIdentifier { uri: uri.clone(), version },
            content_changes: vec![lsp_types::TextDocumentContentChangeEvent { range: None, range_length: None, text: text.clone() }],
        });
        BuildScheduler::process_rebuilds(&mut session, false);
        let found = definition_targets(&mut session, &views, position_of(&text, second, 0, 1));
        if found.iter().map(|(_, line)| *line).collect::<Vec<_>>() != [expected] {
            wrong.push(format!("version {version}: {found:?}, expected line {expected}"));
        }
    }
    Odoo::handle_did_close(&mut session, lsp_types::DidCloseTextDocumentParams { text_document: lsp_types::TextDocumentIdentifier { uri } });
    for (needle, delta) in [(">x_vs<", 1), ("model=\"x_vs", 7)] {
        if let Some(edit) = rename(&mut session, &views, position_of(&content, needle, 0, delta), "x_new") {
            wrong.push(format!("{needle}: renamed {edit:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// The rename at `position` is refused, by the preparation too.
pub(crate) fn assert_not_renamed(session: &mut SessionInfo, path: &str, position: Position, what: &str) {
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
    for needle in ["title\" string=\"in subview\"", "title == 'in subview'"] {
        assert_eq!(definition_targets(&mut session, &views, position_of(&content, needle, 0, 2)), vec![], "definition of {needle}");
    }
    // that of a subview of the base view is known
    for needle in ["title\" string=\"in list\"", "title\" string=\"of the view\""] {
        assert!(!definition_targets(&mut session, &views, position_of(&content, needle, 0, 2)).is_empty(), "definition of {needle}");
    }
    // a view extending another one without naming its model takes the model of the view it extends
    let models = module_file("models/lambda_cases.py");
    let python = std::fs::read_to_string(&models).unwrap();
    let title = vec![("lambda_cases.py".to_string(), line_of(&python, "    title = fields"))];
    let qty = vec![("lambda_cases.py".to_string(), line_of(&python, "    qty = fields"))];
    assert_eq!(definition_targets(&mut session, &views, position_of(&content, "not title", 0, 5)), title, "definition in inherited view without model");
    assert_eq!(definition_targets(&mut session, &views, position_of(&content, "qty\" string=\"from the inherited model", 0, 2)), qty, "field of inherited view without model");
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
        .replace("<field name=\"label\" string=\"in subview\"", "<field name=\"title\" string=\"in subview\"");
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

/// A field is found in all the places of an expression and of a statement.
pub fn test_references_everywhere(mut session: SessionInfo) {
    let path = module_file("models/position_cases.py");
    let text = std::fs::read_to_string(&path).unwrap();
    let expected = text.replace("place_mark", "new_mark");
    for needle in ["    place_mark = fields", "unk[rec.place_mark]['a']", "case rec.place_mark", "getattr(rec, 'place_mark"] {
        let at = needle.find("place_mark").unwrap() as u32 + 1;
        let texts = renamed_texts(&mut session, &path, position_of(&text, needle, 0, at), "new_mark");
        let found = texts.get("position_cases.py").expect("the edits of the file");
        let missed: Vec<(usize, &str)> = found.lines().enumerate().filter(|(_, line)| line.contains("place_mark")).map(|(index, line)| (index + 1, line.trim())).collect();
        assert!(missed.is_empty(), "from {needle}: {missed:?}");
        assert_eq!(found, &expected, "from {needle}");
    }
}

/// An extension of a search view evaluates its expressions as the search view does: on the context, not on a record.
pub fn test_search_view_extension(mut session: SessionInfo) {
    let views = module_file("views/xml_lsp_views.xml");
    let content = std::fs::read_to_string(&views).unwrap();
    let extension = r#"<record id="thing_search_inherit" model="ir.ui.view">
        <field name="name">xml_lsp.thing.search.inherit</field>
        <field name="model">xml_lsp.thing</field>
        <field name="inherit_id" ref="thing_search"/>
        <field name="arch" type="xml">
            <xpath expr="//filter[@name='positive']" position="after">
                <filter name="added" invisible="total" context="{'of_added': name}"
                    domain="[('line_ids', '!=', False)]"/>
            </xpath>
        </field>
    </record>
    <menuitem id="menu_root""#;
    let extended = content.replacen(r#"<menuitem id="menu_root""#, extension, 1);
    let uri = FileMgr::pathname2uri(&views);
    let text = extended.clone();
    let text_document = lsp_types::TextDocumentItem { uri: uri.clone(), language_id: S!("xml"), version: 1, text };
    Odoo::handle_did_open(&mut session, lsp_types::DidOpenTextDocumentParams { text_document });
    BuildScheduler::process_rebuilds(&mut session, false);
    let mut targets = |needle: &str, delta: u32| {
        definition_targets(&mut session, &views, position_of(&extended, needle, 0, delta))
    };
    let of_domain = targets("[('line_ids', '!=', False)]", 4);
    let wrong: Vec<_> = [("invisible=\"total", 12), ("'of_added': name", 13)]
        .into_iter()
        .map(|(needle, delta)| (needle, targets(needle, delta)))
        .filter(|(_, found)| !found.is_empty())
        .collect();
    let text_document = lsp_types::TextDocumentIdentifier { uri };
    Odoo::handle_did_close(&mut session, lsp_types::DidCloseTextDocumentParams { text_document });
    BuildScheduler::process_rebuilds(&mut session, false);
    // the extension is read: the paths of its domains are on the model
    assert_eq!(of_domain.len(), 1, "{of_domain:?}");
    assert!(wrong.is_empty(), "taken for fields: {wrong:?}");
}
