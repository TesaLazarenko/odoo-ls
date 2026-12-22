//! The renames of the JS side (DESIGN-E steps 8 to 10): the rename of a file (`workspace/willRenameFiles`), the rename of a
//! symbol, and the insertion of a component that a template names and its class does not know.
//!
//! One rule for all of them: any doubt refuses everything. A refused rename is an error with a message and no edit; a rename
//! never gives a partial edit.

use std::collections::BTreeMap;

use lsp_types::{RenameFilesParams, TextEdit, Uri, WorkspaceEdit};
use serde_json::Value;

use crate::core::file_mgr::FileMgr;
use crate::threads::SessionInfo;
use crate::utils::HashMap;

/// The most JS files of a folder whose importers are staged for its rename
const MAX_FOLDER_FILES: usize = 3000;

/// The `.js` files below `dir` (not `node_modules`, not hidden folders), sorted
fn js_files_below(dir: &std::path::Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<_> = entries.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        if out.len() >= MAX_FOLDER_FILES {
            return;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();
        if path.is_dir() {
            if name != "node_modules" && !name.starts_with('.') {
                js_files_below(&path, out);
            }
        } else if name.ends_with(".js") {
            out.push(path.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// Whether the edits may be applied to the file at `path`: a JS file of the workspace, no generated document, no declaration
/// file, no configuration file
fn is_editable_js(session: &SessionInfo, path: &str) -> bool {
    path.ends_with(".js")
        && !path.ends_with(".d.ts")
        && !crate::features::owl_virtual::is_owl_artifact_path(path)
        && !path.contains("/node_modules/")
        && session.file_mgr().is_in_workspace(path)
}

/// `workspace/willRenameFiles`: the edits of the imports that name the files that move. TypeScript computes them; what it
/// edits outside the JS files of the workspace (the `jsconfig.json` that names the file, a generated document) is dropped.
pub fn will_rename_files(session: &mut SessionInfo, params: RenameFilesParams) -> Option<WorkspaceEdit> {
    let mut by_file: BTreeMap<String, Vec<TextEdit>> = BTreeMap::new();
    manifest_data_edits(session, &params.files, &mut by_file);
    let mut renames: Vec<(String, String)> = vec![];
    let mut anchors: Vec<String> = vec![];
    for file in &params.files {
        let (old, new) = (FileMgr::uri2pathname(&file.old_uri), FileMgr::uri2pathname(&file.new_uri));
        // nothing leaves the workspace and nothing comes from outside it
        if !session.file_mgr().is_in_workspace(&old) || !session.file_mgr().is_in_workspace(&new) {
            continue;
        }
        let old_path = std::path::Path::new(&old);
        if old_path.is_dir() {
            js_files_below(old_path, &mut anchors);
        } else if old.ends_with(".js") {
            anchors.push(old.clone());
        } else {
            continue;
        }
        renames.push((old, new));
    }
    if !renames.is_empty() && !anchors.is_empty() {
        // the files that import the ones that move are in TypeScript's program, open or not
        let roots = crate::core::js_import_graph::reference_roots(session, &anchors);
        let answer = session.sync_odoo.tsserver_bridge.as_mut().and_then(|bridge| {
            bridge.stage_transient_roots(&roots);
            bridge.stage_transient_roots(&anchors);
            bridge.commit_staged_roots();
            bridge.will_rename_files(&renames)
        });
        if let Some(answer) = answer
            && let Ok(given) = serde_json::from_value::<WorkspaceEdit>(answer)
        {
            for (uri, edits) in given.changes.unwrap_or_default() {
                let path = FileMgr::uri2pathname(uri.as_str());
                if !is_editable_js(session, &path) {
                    tracing::debug!("willRenameFiles: an edit of {path} is dropped, it is no JS file of the workspace");
                    continue;
                }
                by_file.entry(path).or_default().extend(edits);
            }
            if let Some(lsp_types::DocumentChanges::Edits(documents)) = given.document_changes {
                for document in documents {
                    let path = FileMgr::uri2pathname(document.text_document.uri.as_str());
                    if !is_editable_js(session, &path) {
                        tracing::debug!("willRenameFiles: an edit of {path} is dropped, it is no JS file of the workspace");
                        continue;
                    }
                    for edit in document.edits {
                        let edit = match edit {
                            lsp_types::OneOf::Left(edit) => edit,
                            lsp_types::OneOf::Right(annotated) => annotated.text_edit,
                        };
                        by_file.entry(path.clone()).or_default().push(edit);
                    }
                }
            }
        }
    }
    by_file.retain(|_, edits| !edits.is_empty());
    if by_file.is_empty() {
        return None;
    }
    // a relative path that leaves the module is written the way Odoo writes it: `@module/path`
    for (path, edits) in by_file.iter_mut().filter(|(path, _)| path.ends_with(".js")) {
        let importer_after = new_place(path, &renames);
        for edit in edits.iter_mut() {
            if edit.new_text.starts_with('.') && let Some(alias) = alias_for(&importer_after, &edit.new_text) {
                edit.new_text = alias;
            }
        }
    }
    let changes: std::collections::HashMap<Uri, Vec<TextEdit>> = by_file.into_iter().map(|(path, edits)| (FileMgr::pathname2uri(&path), edits)).collect();
    Some(WorkspaceEdit { changes: Some(changes), document_changes: None, change_annotations: None })
}

/// The edits of the `data`, `demo` and other lists of paths of a manifest whose module has a file (or a folder) renamed.
fn manifest_data_edits(session: &SessionInfo, files: &[lsp_types::FileRename], by_file: &mut BTreeMap<String, Vec<TextEdit>>) {
    use ruff_python_ast::{Expr, Stmt};
    use ruff_text_size::Ranged;

    let module_root = |path: &str| -> Option<std::path::PathBuf> {
        let path = std::path::Path::new(path);
        path.ancestors().skip(1).find(|ancestor| ancestor.join("__manifest__.py").is_file()).map(std::path::Path::to_path_buf)
    };
    for file in files {
        let old_path = FileMgr::uri2pathname(&file.old_uri);
        let new_path = FileMgr::uri2pathname(&file.new_uri);
        let (Some(old_root), Some(new_root)) = (module_root(&old_path), module_root(&new_path)) else { continue };
        if old_root != new_root {
            continue;
        }
        let Ok(old_rel) = std::path::Path::new(&old_path).strip_prefix(&old_root) else { continue };
        let Ok(new_rel) = std::path::Path::new(&new_path).strip_prefix(&new_root) else { continue };
        let old_rel = old_rel.to_string_lossy().replace('\\', "/");
        let new_rel = new_rel.to_string_lossy().replace('\\', "/");
        let manifest_path = old_root.join("__manifest__.py").to_string_lossy().replace('\\', "/");
        let text = match session.file_mgr().get_file_info(&manifest_path).and_then(|info| session.file_mgr()[info].text_document()) {
            Some(document) => document.contents().to_string(),
            None => match crate::utils::read_source(&manifest_path) {
                Ok(text) => text,
                Err(_) => continue,
            },
        };
        let Ok(parsed) = ruff_python_parser::parse_module(&text) else { continue };
        let [Stmt::Expr(manifest_stmt)] = parsed.suite().as_ref() else { continue };
        let Expr::Dict(dict) = &*manifest_stmt.value else { continue };
        let mut edits = vec![];
        for item in dict.items.iter() {
            let Some(Expr::StringLiteral(key)) = &item.key else { continue };
            if !crate::features::document_link::MODULE_PATHS.contains(&key.value.to_str()) {
                continue;
            }
            let Expr::List(list) = &item.value else { continue };
            for entry in list.elts.iter() {
                let Expr::StringLiteral(value) = entry else { continue };
                let value_text = value.value.to_str();
                let updated = if value_text == old_rel {
                    Some(new_rel.clone())
                } else {
                    value_text.strip_prefix(old_rel.as_str()).filter(|rest| rest.starts_with('/'))
                        .map(|rest| format!("{new_rel}{rest}"))
                };
                let Some(updated) = updated else { continue };
                let raw = &text[value.range().start().to_usize()..value.range().end().to_usize()];
                let quote = raw.chars().next().filter(|c| *c == '\'' || *c == '"').unwrap_or('\'');
                if updated.contains(quote) {
                    continue;
                }
                let range = crate::features::owl_virtual::byte_range_to_lsp_range(&text, value.range().start().to_usize()..value.range().end().to_usize(), session.sync_odoo.encoding);
                edits.push(TextEdit { range, new_text: format!("{quote}{updated}{quote}") });
            }
        }
        if !edits.is_empty() {
            by_file.entry(manifest_path).or_default().extend(edits);
        }
    }
}

/// Where `path` is after the renames (a file in a folder that moves moves with it)
fn new_place(path: &str, renames: &[(String, String)]) -> String {
    for (old, new) in renames {
        if path == old {
            return new.clone();
        }
        if let Some(rest) = path.strip_prefix(old.as_str()).filter(|rest| rest.starts_with('/')) {
            return format!("{new}{rest}");
        }
    }
    path.to_string()
}

/// `<module>` and the rest of the path for a file at `<..>/<module>/static/src/<rest>`
fn module_and_rest(path: &str) -> Option<(&str, &str)> {
    let (before, rest) = path.rsplit_once("/static/src/")?;
    let module = before.rsplit('/').next().filter(|module| !module.is_empty())?;
    Some((module, rest))
}

/// `@module/rest` for the file that `relative` names from `importer`, when it is in another module than the importer
fn alias_for(importer: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = importer.rsplit_once('/')?.0.split('/').collect();
    for part in relative.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    let target = parts.join("/");
    let target_file = format!("{target}.js");
    let (target_module, rest) = module_and_rest(&target_file)?;
    let (importer_module, _) = module_and_rest(importer)?;
    if target_module == importer_module {
        return None;
    }
    Some(format!("@{target_module}/{}", rest.strip_suffix(".js").unwrap_or(rest)))
}

// ———————————————————————————————————————————————— rename of a symbol ————————————————————————————————————————————————

use lsp_types::{Position, PrepareRenameResponse, Range, RenameParams, TextDocumentPositionParams};

use crate::core::file_mgr::FileInfoKey;
use crate::core::tsserver_bridge::TsLocation;
use crate::features::owl_virtual::{self, RenameSite};

/// The words that no name can be
const RESERVED: &[&str] = &[
    "break", "case", "catch", "class", "const", "continue", "debugger", "default", "delete", "do", "else", "enum", "export", "extends",
    "false", "finally", "for", "function", "if", "import", "in", "instanceof", "new", "null", "return", "super", "switch", "this",
    "throw", "true", "try", "typeof", "var", "void", "while", "with", "yield", "let", "static", "await", "async", "implements",
    "interface", "package", "private", "protected", "public", "arguments", "eval", "undefined",
];

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        && !RESERVED.contains(&name)
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The identifier that the offset is in or at the end of, as a byte range
fn word_at(text: &str, offset: usize) -> Option<std::ops::Range<usize>> {
    if offset > text.len() || !text.is_char_boundary(offset) {
        return None;
    }
    let start = text[..offset].char_indices().rev().take_while(|(_, c)| is_word_char(*c)).last().map_or(offset, |(at, _)| at);
    let end = offset + text[offset..].char_indices().take_while(|(_, c)| is_word_char(*c)).last().map_or(0, |(at, c)| at + c.len_utf8());
    (start < end && !text[start..].starts_with(|c: char| c.is_ascii_digit())).then_some(start..end)
}

/// Whether `word` stands in `text` as a whole word
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        text[..at].chars().next_back().is_none_or(|c| !is_word_char(c)) && text[at + word.len()..].chars().next().is_none_or(|c| !is_word_char(c))
    })
}

/// Whether the place at `start` of the JS `text` is a prop of a component: after `props.`, or in the object of `static props`,
/// `X.props =` or `useProps(..)`. Props are used by the tags of other templates, and that list is not complete.
fn is_prop_place(text: &str, start: usize, is_js: bool) -> bool {
    if text.get(..start).is_some_and(|before| before.trim_end().ends_with("props.") || before.trim_end().ends_with("props?.")) {
        return true;
    }
    if !is_js {
        return false;
    }
    use oxc::allocator::Allocator;
    use oxc::ast::ast::{AssignmentExpression, AssignmentTarget, CallExpression, Expression, PropertyDefinition, PropertyKey};
    use oxc::ast_visit::{Visit, walk};
    use oxc::span::GetSpan;
    struct Props {
        spans: Vec<(u32, u32)>,
    }
    impl<'a> Visit<'a> for Props {
        fn visit_property_definition(&mut self, it: &PropertyDefinition<'a>) {
            if let PropertyKey::StaticIdentifier(id) = &it.key && id.name == "props" && let Some(value) = &it.value {
                let span = value.span();
                self.spans.push((span.start, span.end));
            }
            walk::walk_property_definition(self, it);
        }
        fn visit_assignment_expression(&mut self, it: &AssignmentExpression<'a>) {
            if let AssignmentTarget::StaticMemberExpression(member) = &it.left && member.property.name == "props" {
                let span = it.right.span();
                self.spans.push((span.start, span.end));
            }
            walk::walk_assignment_expression(self, it);
        }
        fn visit_call_expression(&mut self, it: &CallExpression<'a>) {
            if let Expression::Identifier(id) = &it.callee && id.name == "useProps" {
                self.spans.push((it.span.start, it.span.end));
            }
            walk::walk_call_expression(self, it);
        }
    }
    let allocator = Allocator::default();
    let parsed = oxc::parser::Parser::new(&allocator, text, oxc::span::SourceType::mjs()).parse();
    let mut finder = Props { spans: vec![] };
    finder.visit_program(&parsed.program);
    finder.spans.iter().any(|(from, to)| *from as usize <= start && start < *to as usize)
}

/// What is known of a place where a rename can start
struct Origin {
    path: String,
    file_info: FileInfoKey,
    is_js: bool,
    old_name: String,
    /// Where the word is in the file
    word: std::ops::Range<usize>,
    line: u32,
    character: u32,
}

/// Refusal: the message the client shows
type Refusal = String;

fn refuse<T>(message: &str) -> Result<T, Refusal> {
    Err(message.to_string())
}

fn is_template_file(session: &mut SessionInfo, path: &str) -> bool {
    read_seen(session, path).is_some_and(|text| text.contains("t-name=") || text.contains("t-inherit="))
}

/// The file and the word under the cursor, for a JS file or a file of templates; `None` for any other file
fn origin_of(session: &mut SessionInfo, params: &TextDocumentPositionParams) -> Option<Result<Origin, Refusal>> {
    let path = FileMgr::uri2pathname(params.text_document.uri.as_str());
    let is_js = path.ends_with(".js");
    if !is_js && !(path.ends_with(".xml") && is_template_file(session, &path)) {
        return None;
    }
    Some(origin_in(session, path, is_js, params.position))
}

fn origin_in(session: &mut SessionInfo, path: String, is_js: bool, position: Position) -> Result<Origin, Refusal> {
    let Some(file_info) = session.file_mgr().get_file_info(&path) else { return refuse("The file is not known to the server") };
    let encoding = session.sync_odoo.encoding;
    let Some(text) = read_seen(session, &path) else { return refuse("The file cannot be read") };
    let offset = session.file_mgr()[file_info].position_to_offset(position.line, position.character, encoding);
    let Some(word) = word_at(&text, offset) else { return refuse("The cursor is not on a name") };
    let old_name = text[word.clone()].to_string();
    Ok(Origin { path, file_info, is_js, old_name, word, line: position.line, character: position.character })
}

/// The cheap tests of a rename (the ones `prepareRename` runs too): the name under the cursor is a member, a function or a class
/// that may be renamed. TypeScript has the last word on a JS file.
fn check_origin(session: &mut SessionInfo, origin: &Origin) -> Result<(), Refusal> {
    let Some(text) = read_seen(session, &origin.path) else { return refuse("The file cannot be read") };
    if is_prop_place(&text, origin.word.start, origin.is_js) {
        return refuse("A prop is not renamed: the tags that pass it in other templates cannot all be found");
    }
    if !origin.is_js {
        let xml_byte = origin.word.start;
        let (line, character) = (origin.line, origin.character);
        let Some((doc, _)) = owl_virtual::locate_doc_at_cursor(session, origin.file_info, line, character) else {
            return refuse("Only a name in an expression of a template can be renamed (not a template name, a tag, a prop, an event or a variable)");
        };
        if doc.is_tag_at(xml_byte) || doc.is_key_at(xml_byte) {
            return refuse("A tag and the name of a prop are not renamed");
        }
    }
    Ok(())
}

pub fn prepare(session: &mut SessionInfo, params: &TextDocumentPositionParams) -> Option<Option<PrepareRenameResponse>> {
    let origin = match origin_of(session, params)? {
        Ok(origin) => origin,
        Err(_) => return Some(None),
    };
    if check_origin(session, &origin).is_err() {
        return Some(None);
    }
    let encoding = session.sync_odoo.encoding;
    // TypeScript says whether the place is a name that it renames: a string, a comment and a keyword are not
    if origin.is_js {
        let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
        if bridge.prepare_rename(&origin.path, origin.line, origin.character).is_none() {
            return Some(None);
        }
    }
    let text = read_seen(session, &origin.path)?;
    let range: Range = owl_virtual::byte_range_to_lsp_range(&text, origin.word.clone(), encoding);
    Some(Some(PrepareRenameResponse::RangeWithPlaceholder { range, placeholder: origin.old_name }))
}

/// One edit as TypeScript gave it, in the file it belongs to after the mapping
struct Edit {
    path: String,
    range: Range,
    new_text: String,
}

fn editable(session: &SessionInfo, path: &str) -> bool {
    (path.ends_with(".js") || path.ends_with(".xml"))
        && !path.ends_with(".d.ts")
        && !crate::features::owl_virtual::is_owl_artifact_path(path)
        && !crate::core::js_declarations::is_declaration_doc_path(path)
        && !path.contains("/node_modules/")
        && session.file_mgr().is_in_workspace(path)
}

/// The edits of a workspace edit of TypeScript, as `(location, new text)`
fn edits_of(value: &Value) -> Vec<(TsLocation, String)> {
    let mut out = vec![];
    let mut push = |uri: &str, edits: &Value| {
        let path = FileMgr::uri2pathname(uri);
        for edit in edits.as_array().into_iter().flatten() {
            let number = |value: Option<&Value>| value.and_then(Value::as_u64).map(|n| n as u32);
            let range = edit.get("range");
            let (Some(start), Some(end)) = (range.and_then(|r| r.get("start")), range.and_then(|r| r.get("end"))) else { continue };
            let (Some(sl), Some(sc), Some(el), Some(ec)) = (number(start.get("line")), number(start.get("character")), number(end.get("line")), number(end.get("character"))) else { continue };
            out.push(((path.clone(), sl, sc, el, ec), edit.get("newText").and_then(Value::as_str).unwrap_or_default().to_string()));
        }
    };
    if let Some(changes) = value.get("changes").and_then(Value::as_object) {
        for (uri, edits) in changes {
            push(uri, edits);
        }
    }
    for document in value.get("documentChanges").and_then(Value::as_array).into_iter().flatten() {
        if let (Some(uri), Some(edits)) = (document.pointer("/textDocument/uri").and_then(Value::as_str), document.get("edits")) {
            push(uri, edits);
        } else if document.get("kind").is_some() {
            // a created, renamed or deleted file is no edit of a text
            push("", &Value::Null);
        }
    }
    out
}

pub fn rename(session: &mut SessionInfo, params: &RenameParams) -> Option<Result<WorkspaceEdit, Refusal>> {
    // the patches of the files that are not open hold places of the name too
    crate::core::js_patches::need_all_copies(session);
    let origin = match origin_of(session, &params.text_document_position)? {
        Ok(origin) => origin,
        Err(message) => return Some(Err(message)),
    };
    Some(rename_origin(session, &origin, &params.new_name))
}

fn rename_origin(session: &mut SessionInfo, origin: &Origin, new_name: &str) -> Result<WorkspaceEdit, Refusal> {
    if session.sync_odoo.tsserver_bridge.is_none() {
        return refuse("TypeScript is not running: nothing is renamed without it");
    }
    if !is_identifier(new_name) {
        return refuse("The new name is not a JavaScript identifier");
    }
    if new_name == origin.old_name {
        return refuse("The new name is the old one");
    }
    begin_request(session);
    check_origin(session, origin)?;
    let encoding = session.sync_odoo.encoding;
    let restarts = session.sync_odoo.tsserver_bridge.as_ref().map(|bridge| bridge.restarts()).unwrap_or_default();
    if !session.file_mgr().is_in_workspace(&origin.path) {
        return refuse("The file is outside the workspace");
    }

    // what TypeScript is asked, and the files that must be in its program
    let mut asks: Vec<TsLocation> = vec![];
    let mut docs: Vec<crate::features::js_references::InheritedDoc> = vec![];
    let mut declaring: Vec<String> = vec![];
    let mut is_member = true;
    let mut assigned: Vec<TsLocation> = vec![];
    if origin.is_js {
        let staged = crate::features::js_references::stage_for_js_symbol(session, origin.file_info, origin.line, origin.character).ok_or("TypeScript knows nothing of this place")?;
        let bridge = session.sync_odoo.tsserver_bridge.as_mut().ok_or("TypeScript is not running")?;
        if bridge.prepare_rename(&origin.path, origin.line, origin.character).is_none() && staged.copy.is_none() {
            return refuse("This is not a name that can be renamed (a string, a comment, a keyword)");
        }
        // a declaration that is not a member: a function, a class, a constant
        if staged.definitions.iter().any(|(file, ..)| crate::core::js_declarations::is_registry_doc_path(file)) {
            return refuse("The name is declared in the generated declarations of the registries (env.services.x): it is renamed at the registration, not here");
        }
        for (file, sl, sc, ..) in &staged.definitions {
            let Some(definition_text) = read_seen(session, file) else { continue };
            let index = ruff_source_file::LineIndex::from_source_text(&definition_text);
            let at = crate::core::file_mgr::position_to_offset_with_line_index(&index, &definition_text, *sl, *sc, ruff_source_file::PositionEncoding::Utf16);
            let before = definition_text[..at].trim_end();
            let keyword = ["function", "class", "const", "let", "var"].iter().any(|keyword| before.ends_with(keyword));
            let in_import = before.rfind(['{', ';']).is_some_and(|open| definition_text.as_bytes().get(open) == Some(&b'{') && before[..open].trim_end().ends_with("import"));
            if keyword || in_import {
                is_member = false;
            }
        }
        asks.push((origin.path.clone(), origin.line, origin.character, origin.line, origin.character));
        if let Some(copy) = &staged.copy {
            let (copy_line, copy_character) = crate::core::js_patches::to_copy_position(session, &origin.path, origin.line, origin.character);
            asks.push((copy.clone(), copy_line, copy_character, copy_line, copy_character));
        }
        asks.extend(staged.extra_anchors.iter().cloned());
        assigned = staged.assigned_hits.clone();
        declaring.extend(staged.anchor_files.iter().cloned());
        docs = staged.remap_docs;
    } else {
        let staged = crate::features::js_references::stage_for_xml_member(session, origin.file_info, origin.line, origin.character).ok_or("TypeScript knows nothing of this place")?;
        if staged.local {
            return refuse("A variable of a template (t-as, t-set) is not renamed");
        }
        if staged.doc.shim.is_some() {
            return refuse("The component is not exported: its uses in the templates cannot all be found");
        }
        if staged.anchors.is_empty() {
            return refuse("The member is not found in the class of the template");
        }
        asks.push((staged.doc.virtual_path.clone(), staged.v_line, staged.v_char, staged.v_line, staged.v_char));
        for (file, line, character) in &staged.anchors {
            if crate::core::js_patches::is_members_doc_path(file) {
                asks.push((file.clone(), *line, *character, *line, *character));
            }
        }
        assigned = staged.assigned_hits.clone();
        declaring.extend(staged.anchor_files.iter().cloned());
        let mut remap = staged.inherited;
        remap.push(crate::features::js_references::InheritedDoc { doc: staged.doc, xml_fi: origin.file_info });
        docs = remap;
    }
    commit_staged(session);

    // the templates and the files of the classes that the rename reaches
    let class_files = reached_files(session, &declaring, &docs);
    check_templates(session, &class_files, &docs, &origin.old_name)?;
    if is_member {
        check_new_name_is_free(session, &class_files, new_name)?;
    }

    // TypeScript renames, at every place that stands for the symbol: any answer that is missing refuses everything
    let mut raw: Vec<(TsLocation, String)> = vec![];
    for (path, line, character, ..) in &asks {
        let bridge = session.sync_odoo.tsserver_bridge.as_mut().ok_or("TypeScript is not running")?;
        let Some(answer) = bridge.rename(path, *line, *character, new_name) else {
            return refuse("TypeScript gave no answer for the rename: nothing is renamed");
        };
        raw.extend(edits_of(&answer));
    }
    // the places of `this.x =` of the patch, which the members document does not see
    for (path, sl, sc, el, ec) in &assigned {
        raw.push(((path.clone(), *sl, *sc, *el, *ec), new_name.to_string()));
    }

    // every edit is in a file that may be edited, at the old name, outside strings and props
    let mut mapped: Vec<Edit> = vec![];
    for (location, text) in raw {
        let site = match crate::core::js_patches::real_location(session, &location) {
            Some(Some(real)) => {
                // the head of a class copy (`class Zz extends X {`) is not the text of the real file (`patch(X.prototype, {`): the real
                // file says its own place
                if crate::core::js_patches::is_copy_path(&location.0) && !text_at_is(session, &real, &origin.old_name, encoding) {
                    continue;
                }
                Some((real, text.clone(), false))
            }
            Some(None) => continue,
            None => None,
        };
        if let Some((real, text, _)) = site {
            let range = Range { start: Position { line: real.1, character: real.2 }, end: Position { line: real.3, character: real.4 } };
            mapped.push(Edit { path: real.0, range, new_text: text });
            continue;
        }
        let doc_site = docs.iter().find_map(|d| match d.doc.rename_site(session, d.xml_fi, encoding, &location) {
            RenameSite::NotHere => None,
            other => Some(other),
        });
        match doc_site {
            Some(RenameSite::Xml { location: xml, shorthand }) => {
                let path = FileMgr::uri2pathname(xml.uri.as_str());
                let text = if shorthand { format!("{}: {text}", origin.old_name) } else { text };
                mapped.push(Edit { path, range: xml.range, new_text: text });
            }
            Some(RenameSite::Inserted) => {}
            Some(_) => return refuse("A name that TypeScript renames is not in the text of a template: nothing is renamed"),
            None => {
                // what a generated document says of the name follows the real files: its edits are dropped
                if owl_virtual::is_owl_artifact_path(&location.0) || crate::core::js_declarations::is_declaration_doc_path(&location.0) {
                    continue;
                }
                let range = Range { start: Position { line: location.1, character: location.2 }, end: Position { line: location.3, character: location.4 } };
                mapped.push(Edit { path: location.0, range, new_text: text });
            }
        }
    }
    if is_member {
        add_untyped_uses(session, &class_files, &mut mapped, &origin.old_name, new_name);
    }
    // an answer that spans a restart of TypeScript comes from a project that was not loaded whole: no edit
    if session.sync_odoo.tsserver_bridge.as_ref().map(|bridge| bridge.restarts()).unwrap_or_default() != restarts {
        return refuse("TypeScript was restarted during the rename: nothing is renamed, try again");
    }
    finish(session, mapped, &origin.old_name, new_name, is_member)
}

/// A use of the member on a receiver that TypeScript knows nothing of (`item.flip()` where `item` is a parameter with no type) is
/// the same name as far as anybody can tell: it is renamed with the others, in the files that the rename changes anyway. A
/// receiver of a known type keeps its own member.
fn add_untyped_uses(session: &mut SessionInfo, class_files: &[String], mapped: &mut Vec<Edit>, old_name: &str, new_name: &str) {
    let encoding = session.sync_odoo.encoding;
    let mut files: Vec<String> = mapped.iter().map(|edit| edit.path.clone()).filter(|path| path.ends_with(".js")).collect();
    files.extend(class_files.iter().cloned());
    files.sort();
    files.dedup();
    for file in files {
        let Some(text) = read_seen(session, &file) else { continue };
        for (at, _) in text.match_indices(old_name) {
            let end = at + old_name.len();
            let (before, after) = (text[..at].chars().next_back(), text[end..].chars().next());
            if before != Some('.') || after.is_some_and(is_word_char) || text[..at].ends_with("..") || text[..at].ends_with("this.") {
                continue;
            }
            let range = owl_virtual::byte_range_to_lsp_range(&text, at..end, encoding);
            if mapped.iter().any(|edit| edit.path == file && edit.range == range) {
                continue;
            }
            let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() else { return };
            let hover = bridge.get_hover(&file, range.start.line, range.start.character).unwrap_or_default();
            if hover.contains("```typescript\nany\n```") {
                mapped.push(Edit { path: file.clone(), range, new_text: new_name.to_string() });
            }
        }
    }
}

/// Whether the real file has `name` at the place
fn text_at_is(session: &mut SessionInfo, place: &TsLocation, name: &str, encoding: ruff_source_file::PositionEncoding) -> bool {
    let Some(text) = read_seen(session, &place.0) else { return false };
    let index = ruff_source_file::LineIndex::from_source_text(&text);
    let start = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, place.1, place.2, encoding);
    let end = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, place.3, place.4, encoding);
    text.get(start..end) == Some(name)
}

/// The versions of the open documents at the start, and the hash of each file when it was first read
type Seen = (HashMap<String, Option<i32>>, HashMap<String, u64>);

thread_local! {
    /// What the request that runs saw: the version of each open document at its start, and the text of each file when it was first read
    static SEEN: std::cell::RefCell<Seen> = Default::default();
}

fn hash_text(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// The versions of the open documents, at the start of a request
fn begin_request(session: &SessionInfo) {
    let versions: HashMap<String, Option<i32>> = session.file_mgr().iter_file_keys()
        .map(|key| &session.file_mgr()[*key])
        .filter(|file| file.opened)
        .map(|file| (file.uri.clone(), file.version))
        .collect();
    SEEN.with(|seen| *seen.borrow_mut() = (versions, HashMap::default()));
}

/// The text of a file as the request reads it; the first reading is what the edit is checked against at the end
fn read_seen(session: &mut SessionInfo, path: &str) -> Option<String> {
    let text = owl_virtual::read_real_js(session, path)?;
    SEEN.with(|seen| {
        seen.borrow_mut().1.entry(path.to_string()).or_insert_with(|| hash_text(&text));
    });
    Some(text)
}

/// Whether a file of the edit is as the request first saw it: an open document has the version it had at the start, any file the
/// text it had when it was first read
fn unchanged_since_start(session: &mut SessionInfo, path: &str) -> bool {
    let (version_now, opened) = match session.file_mgr().get_file_info(path) {
        Some(key) => (session.file_mgr()[key].version, session.file_mgr()[key].opened),
        None => (None, false),
    };
    let (version_then, hash_then) = SEEN.with(|seen| {
        let seen = seen.borrow();
        (seen.0.get(path).copied(), seen.1.get(path).copied())
    });
    let now = owl_virtual::read_real_js(session, path);
    same_as_at_start(opened, version_then, version_now, hash_then, now.as_deref())
}

/// The rule of [`unchanged_since_start`]: an open document must have the version it had at the start (and must have been open then),
/// a file that was read must have the text it had then; a file never read before has only its version checked
fn same_as_at_start(opened: bool, version_then: Option<Option<i32>>, version_now: Option<i32>, hash_then: Option<u64>, now: Option<&str>) -> bool {
    if opened && version_then != Some(version_now) {
        return false;
    }
    match (hash_then, now) {
        (Some(then), Some(now)) => then == hash_text(now),
        (None, _) => true,
        (Some(_), None) => false,
    }
}

fn commit_staged(session: &mut SessionInfo) {
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        bridge.commit_staged_roots();
    }
}

/// The JS files of the classes that a rename reaches: the declaring ones, the subclasses and the patches of them
fn reached_files(session: &mut SessionInfo, declaring: &[String], docs: &[crate::features::js_references::InheritedDoc]) -> Vec<String> {
    let mut files: Vec<String> = declaring.iter().filter(|file| file.ends_with(".js")).cloned().collect();
    let subclasses: Vec<String> = session.sync_odoo.component_mgr.subclasses_of_files(session, &files).into_iter().map(|descriptor| descriptor.file_path.clone()).collect();
    files.extend(subclasses);
    files.extend(docs.iter().map(|doc| doc.doc.real_path.clone()));
    let mut patches: Vec<String> = vec![];
    for file in &files {
        patches.extend(session.sync_odoo.js_patches.patch_files_targeting(session, file));
    }
    files.extend(patches);
    files.sort();
    files.dedup();
    files
}

/// Templates that do not parse, that have two unrelated owners, or a string `xml` of a class: any of them refuses
fn check_templates(session: &mut SessionInfo, class_files: &[String], docs: &[crate::features::js_references::InheritedDoc], old_name: &str) -> Result<(), Refusal> {
    let owl2 = owl_virtual::uses_owl2(session);
    let mut xml_files: Vec<String> = vec![];
    for file in class_files {
        for path in crate::features::js_references::xml_files_backing_js(session, file) {
            if !xml_files.contains(&path) {
                xml_files.push(path);
            }
        }
    }
    for doc in docs {
        let path = session.file_mgr()[doc.xml_fi].uri.clone();
        if !xml_files.contains(&path) {
            xml_files.push(path);
        }
    }
    for path in &xml_files {
        let Some(text) = read_seen(session, path) else { return refuse("A template of the class cannot be read") };
        let Ok(document) = roxmltree::Document::parse(&text) else {
            return refuse("A template of the class does not parse: its uses of the name would be missed");
        };
        // a template that no component names is typed by the component that calls it: when more than one does, the name is not safe
        for node in document.descendants().filter(|node| node.is_element()) {
            let Some(name) = node.attribute("t-name") else { continue };
            if session.sync_odoo.component_mgr.component_for_template(session, name).is_some() {
                continue;
            }
            let range = node.range();
            if has_word(&text[range], old_name)
                && matches!(crate::features::owl_callers::called_by(session, name, path, owl2), crate::features::owl_callers::CalledBy::Ambiguous)
            {
                return refuse("The name is used in a template that components with nothing in common render: it is not renamed");
            }
        }
    }
    // the template that a class names, found by its text: one that does not parse is not linked to the class at all
    for file in class_files {
        let Some(text) = read_seen(session, file) else { continue };
        let Some(dir) = crate::core::js_patches::module_dir(file) else { continue };
        for at in text.match_indices("template = ").map(|(at, _)| at + "template = ".len()) {
            let Some(quote) = text[at..].chars().next().filter(|c| matches!(c, '"' | '\'')) else { continue };
            let Some(len) = text[at + 1..].find(quote) else { continue };
            let name = &text[at + 1..at + 1 + len];
            for xml in xml_files_naming(std::path::Path::new(dir), name) {
                if let Ok(body) = std::fs::read_to_string(&xml) && roxmltree::Document::parse(&body).is_err() {
                    return refuse("A template of the class does not parse: its uses of the name would be missed");
                }
            }
        }
    }
    for file in class_files {
        let Some(text) = read_seen(session, file) else { continue };
        let mut rest = text.as_str();
        while let Some(at) = rest.find("xml`") {
            let body = &rest[at + 4..];
            let end = body.find('`').unwrap_or(body.len());
            if has_word(&body[..end], old_name) {
                return refuse("The name is used in a template written in the class (xml`...`): it is not renamed");
            }
            rest = &body[end..];
        }
    }
    Ok(())
}

/// The `.xml` files below `dir` that name the template `name`
fn xml_files_naming(dir: &std::path::Path, name: &str) -> Vec<String> {
    fn walk(dir: &std::path::Path, name: &str, depth: u8, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth > 0 && !matches!(path.file_name().and_then(|n| n.to_str()), Some("node_modules" | "lib" | ".git")) {
                    walk(&path, name, depth - 1, out);
                }
            } else if path.extension().and_then(|e| e.to_str()) == Some("xml")
                && std::fs::read_to_string(&path).is_ok_and(|body| body.contains(&format!("t-name=\"{name}\"")) || body.contains(&format!("t-name='{name}'")))
            {
                out.push(path.to_string_lossy().to_string());
            }
        }
    }
    let mut out = vec![];
    walk(&dir.join("static"), name, 6, &mut out);
    out
}

/// The new name is not a member of a class of the files, of its parents, of a subclass or of a patch
fn check_new_name_is_free(session: &mut SessionInfo, class_files: &[String], new_name: &str) -> Result<(), Refusal> {
    for file in class_files {
        if session.sync_odoo.js_patches.names_in_file(session, file).contains(new_name) {
            return refuse("The new name is already a member of the class, of a class that extends it or of a patch");
        }
    }
    if crate::core::js_patches::OWL_NAMES.contains(&new_name) {
        return refuse("The new name is a member of the class that Owl defines");
    }
    Ok(())
}

/// The last tests, on the edits that were found: everything refuses if one thing does
fn finish(session: &mut SessionInfo, mapped: Vec<Edit>, old_name: &str, new_name: &str, is_member: bool) -> Result<WorkspaceEdit, Refusal> {
    let encoding = session.sync_odoo.encoding;
    let mut by_file: BTreeMap<String, Vec<(Range, String)>> = BTreeMap::new();
    for edit in mapped {
        // the value of a shorthand `{ Item }` is the symbol that is renamed, the key stays: `Item: Thing`, never `Thing: Item`
        let edit = if !is_member && edit.new_text == format!("{new_name}: {old_name}") {
            Edit { new_text: format!("{old_name}: {new_name}"), ..edit }
        } else {
            edit
        };
        // `name as other`: the declaration is somewhere that is not edited
        if edit.new_text.contains(" as ") {
            return refuse("The symbol is declared outside the workspace (Odoo or a library): it is not renamed");
        }
        if !editable(session, &edit.path) {
            return refuse("The name is also used in a file that is not part of the workspace (a library, Odoo, a declaration): nothing is renamed");
        }
        let entry = by_file.entry(edit.path).or_default();
        let same = |other: &(Range, String)| other.0 == edit.range;
        match entry.iter().find(|other| same(other)) {
            // the same place twice (the copy and the real file say the same): once
            Some(other) if other.1 == edit.new_text => {}
            Some(_) => return refuse("Two different edits for one place: nothing is renamed"),
            None => entry.push((edit.range, edit.new_text)),
        }
    }
    for path in by_file.keys() {
        if !unchanged_since_start(session, path) {
            return refuse("A file changed while the rename was made: nothing is renamed, try again");
        }
    }
    for (path, edits) in &by_file {
        let Some(text) = read_seen(session, path) else { return refuse("A file with an edit cannot be read") };
        let is_js = path.ends_with(".js");
        let index = ruff_source_file::LineIndex::from_source_text(&text);
        let mut offsets: Vec<(usize, usize)> = vec![];
        for (range, _) in edits {
            let start = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, range.start.line, range.start.character, encoding);
            let end = crate::core::file_mgr::position_to_offset_with_line_index(&index, &text, range.end.line, range.end.character, encoding);
            if text.get(start..end) != Some(old_name) {
                return refuse("An edit would change text that is not the old name: nothing is renamed");
            }
            // a string holds the name of a registry key, an asset or a template: never renamed
            let (before, after) = (text[..start].chars().next_back(), text[end..].chars().next());
            if is_js && before == after && matches!(before, Some('"' | '\'' | '`')) {
                return refuse("The name is in a string (a registry key, a path): it is not renamed");
            }
            if is_prop_place(&text, start, is_js) {
                return refuse("The name is a prop in one of the places: props are not renamed");
            }
            offsets.push((start, end));
        }
        offsets.sort();
        if offsets.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return refuse("Two edits overlap: nothing is renamed");
        }
        // something that is no member: the new name must not be a name of the file already
        if !is_member && is_js {
            let mut cleaned = String::new();
            let mut last = 0;
            for (start, end) in &offsets {
                cleaned.push_str(&text[last..*start]);
                last = *end;
            }
            cleaned.push_str(&text[last..]);
            if has_word(&cleaned, new_name) {
                return refuse("The new name is already used in a file that the rename changes");
            }
        }
    }
    if by_file.is_empty() {
        return refuse("There is nothing to rename");
    }
    // no `didChange` can be applied while this runs, so the check above cannot see an edit that comes behind the answer: a client that
    // takes `documentChanges` gets the version of each open document the rename read, and rejects the edit if it is stale. Any other
    // client gets plain `changes`, and a stale answer is its own to notice (a limit, written in DESIGN-E)
    let versioned = session.sync_odoo.capabilities.workspace.as_ref().and_then(|workspace| workspace.workspace_edit.as_ref()).and_then(|edit| edit.document_changes) == Some(true);
    if versioned {
        let documents: Vec<lsp_types::TextDocumentEdit> = by_file.into_iter().map(|(path, edits)| {
            let version = session.file_mgr().get_file_info(&path).filter(|key| session.file_mgr()[*key].opened).and_then(|key| session.file_mgr()[key].version);
            lsp_types::TextDocumentEdit {
                text_document: lsp_types::OptionalVersionedTextDocumentIdentifier { uri: FileMgr::pathname2uri(&path), version },
                edits: edits.into_iter().map(|(range, new_text)| lsp_types::OneOf::Left(TextEdit { range, new_text })).collect(),
            }
        }).collect();
        return Ok(WorkspaceEdit { changes: None, document_changes: Some(lsp_types::DocumentChanges::Edits(documents)), change_annotations: None });
    }
    let changes: std::collections::HashMap<Uri, Vec<TextEdit>> = by_file.into_iter()
        .map(|(path, edits)| (FileMgr::pathname2uri(&path), edits.into_iter().map(|(range, new_text)| TextEdit { range, new_text }).collect()))
        .collect();
    Ok(WorkspaceEdit { changes: Some(changes), document_changes: None, change_annotations: None })
}

#[cfg(test)]
mod unit {
    use super::*;

    #[test]
    fn a_file_that_changed_during_the_request_is_not_the_same() {
        let text = "this.flip()";
        let then = Some(hash_text(text));
        // open document: same version and text
        assert!(same_as_at_start(true, Some(Some(3)), Some(3), then, Some(text)));
        // another version while the request ran
        assert!(!same_as_at_start(true, Some(Some(3)), Some(4), then, Some(text)));
        // opened after the start
        assert!(!same_as_at_start(true, None, Some(1), then, Some(text)));
        // a file that is not open: its text on disk changed
        assert!(!same_as_at_start(false, None, None, then, Some("this.flop()")));
        assert!(same_as_at_start(false, None, None, then, Some(text)));
        // gone
        assert!(!same_as_at_start(false, None, None, then, None));
        // never read before: nothing to compare but the version
        assert!(same_as_at_start(false, None, None, None, Some(text)));
    }
}
