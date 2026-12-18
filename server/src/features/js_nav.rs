//! Signature help and implementation in JS files and OWL templates (DESIGN-E step 7): TypeScript answers, in the real file or in
//! the document of the template; the class copy of a patch answers where the real file cannot (`super.load(`), and
//! the places of generated documents come back to the real files.

use lsp_types::{GotoDefinitionResponse, Location, Position, SignatureHelp, SignatureHelpContext};

use crate::core::file_mgr::FileInfoKey;
use crate::core::tsserver_bridge::{TsLocation, ts_to_lsp_location};
use crate::features::owl_virtual::{is_owl_artifact_path, locate_doc_at_cursor, map_virtual_ref, stage_doc_and_shim, MappedRef};
use crate::threads::SessionInfo;

/// Whether the cursor is inside the parentheses of a call of `super.name(`
fn in_super_call(text: &str, offset: usize) -> bool {
    let before = &text[..offset.min(text.len())];
    let mut depth = 0i32;
    for (at, c) in before.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' if depth > 0 => depth -= 1,
            '(' => {
                let callee = before[..at].trim_end();
                let name_start = callee.trim_end_matches(|c: char| c.is_alphanumeric() || c == '_' || c == '$').len();
                return callee[..name_start].ends_with("super.");
            }
            ';' | '{' | '}' if depth == 0 => return false,
            _ => {}
        }
    }
    false
}

fn to_help(value: serde_json::Value) -> Option<SignatureHelp> {
    let help: SignatureHelp = serde_json::from_value(value).ok()?;
    (!help.signatures.is_empty()).then_some(help)
}

/// The signature help of the cursor in a JS file or an XML template; `None` for any other
pub fn signature_help(session: &mut SessionInfo, path: &str, position: Position, context: Option<SignatureHelpContext>) -> Option<Option<SignatureHelp>> {
    let encoding = session.sync_odoo.encoding;
    let context = context.and_then(|c| serde_json::to_value(c).ok());
    if path.ends_with(".js") {
        let file_info = session.file_mgr().get_file_info(path)?;
        let copy = crate::core::js_patches::copy_at_cursor(session, file_info, position.line, position.character);
        let offset = session.file_mgr()[file_info].position_to_offset(position.line, position.character, encoding);
        let text = session.file_mgr()[file_info].text_document().map(|td| td.contents().to_string()).unwrap_or_default();
        // `super.load(` in a patch: the real file takes `super` for the prototype of the browser, the copy for the class
        let (copy_line, copy_character) = crate::core::js_patches::to_copy_position(session, path, position.line, position.character);
        if let Some(copy) = copy.as_ref().filter(|_| in_super_call(&text, offset)) {
            let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
            bridge.flush_copy_of(path);
            if let Some(help) = bridge.get_signature_help(copy, copy_line, copy_character, context.clone()).and_then(to_help) {
                return Some(Some(help));
            }
        }
        let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
        let mut help = bridge.get_signature_help(path, position.line, position.character, context.clone()).and_then(to_help);
        if help.is_none() && let Some(copy) = copy {
            bridge.flush_copy_of(path);
            help = bridge.get_signature_help(&copy, copy_line, copy_character, context).and_then(to_help);
        }
        return Some(help);
    }
    if path.ends_with(".xml") {
        let file_info = session.file_mgr().get_file_info(path)?;
        let (doc, xml_byte) = locate_doc_at_cursor(session, file_info, position.line, position.character)?;
        let (line, character) = doc.cursor_ts_pos(xml_byte)?;
        let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
        stage_doc_and_shim(bridge, &doc);
        bridge.commit_staged_roots();
        return Some(bridge.get_signature_help(&doc.virtual_path, line, character, context).and_then(to_help));
    }
    None
}

/// Whether a hit of the copy of a patch is the name of a member of the patch (the class itself is no implementation of anything)
fn keep(session: &SessionInfo, real: &TsLocation) -> bool {
    crate::core::js_patches::is_member_place(session, real)
}

/// The identifier that the offset is in or at the end of
fn word_at(text: &str, offset: usize) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let offset = offset.min(text.len());
    let start = text[..offset].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(offset, |(at, _)| at);
    let end = offset + text[offset..].char_indices().take_while(|(_, c)| is_word(*c)).last().map_or(0, |(at, c)| at + c.len_utf8());
    text[start..end].to_string()
}

fn collect(session: &SessionInfo, raw: &[TsLocation], word: &str, mut docs: impl FnMut(&TsLocation) -> Option<Location>) -> Vec<Location> {
    let mut out: Vec<Location> = vec![];
    for hit in raw {
        // a member that a patch adds is an implementation of the member of that name, not of the class it is added to
        if crate::core::js_patches::is_members_doc_path(&hit.0) && crate::core::js_patches::site_of_members_line(session, hit.1).is_none_or(|site| site.name != word) {
            continue;
        }
        let location = match crate::core::js_patches::real_location(session, hit) {
            Some(Some(real)) => {
                if crate::core::js_patches::is_copy_path(&hit.0) && !keep(session, &real) {
                    continue;
                }
                Some(ts_to_lsp_location(&real))
            }
            Some(None) => None,
            None if is_owl_artifact_path(&hit.0) => docs(hit),
            None => Some(ts_to_lsp_location(hit)),
        };
        if let Some(location) = location && !out.contains(&location) {
            out.push(location);
        }
    }
    out
}

/// The implementations of the symbol under the cursor in a JS file or an XML template; `None` for any other file
pub fn implementation(session: &mut SessionInfo, path: &str, position: Position) -> Option<Option<GotoDefinitionResponse>> {
    let encoding = session.sync_odoo.encoding;
    if path.ends_with(".js") {
        let file_info = session.file_mgr().get_file_info(path)?;
        let raw = implementations_at(session, file_info, path, position.line, position.character, path)?;
        let offset = session.file_mgr()[file_info].position_to_offset(position.line, position.character, encoding);
        let word = session.file_mgr()[file_info].text_document().map(|td| word_at(td.contents(), offset)).unwrap_or_default();
        let found = collect(session, &raw, &word, |_| None);
        return Some((!found.is_empty()).then_some(GotoDefinitionResponse::Array(found)));
    }
    if path.ends_with(".xml") {
        let file_info = session.file_mgr().get_file_info(path)?;
        let (doc, xml_byte) = locate_doc_at_cursor(session, file_info, position.line, position.character)?;
        let (line, character) = doc.cursor_ts_pos(xml_byte)?;
        {
            let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
            stage_doc_and_shim(bridge, &doc);
        }
        // the class of the component is where the subclasses are
        let anchors = vec![doc.real_path.clone()];
        stage_roots(session, &anchors);
        let raw = session.sync_odoo.tsserver_bridge.as_mut()?.get_implementation(&doc.virtual_path, line, character);
        let word = session.file_mgr()[file_info].text_document().map(|td| word_at(td.contents(), xml_byte)).unwrap_or_default();
        let found = collect(session, &raw, &word, |hit| match map_virtual_ref(session, &doc, file_info, encoding, hit) {
            Some(MappedRef::Xml(location)) | Some(MappedRef::RealJs(location)) => Some(location),
            None => None,
        });
        return Some((!found.is_empty()).then_some(GotoDefinitionResponse::Array(found)));
    }
    None
}

fn stage_roots(session: &mut SessionInfo, anchors: &[String]) {
    let roots = crate::core::js_import_graph::reference_roots(session, anchors);
    if let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() {
        bridge.stage_transient_roots(&roots);
        bridge.commit_staged_roots();
    }
}

fn implementations_at(session: &mut SessionInfo, file_info: FileInfoKey, path: &str, line: u32, character: u32, origin: &str) -> Option<Vec<TsLocation>> {
    crate::core::js_patches::need_all_copies(session);
    let mut anchors = vec![origin.to_string()];
    let definitions = session.sync_odoo.tsserver_bridge.as_mut()?.get_definition(path, line, character);
    for (file, dl, ..) in &definitions {
        if file.ends_with(".js") && !is_owl_artifact_path(file) && !anchors.contains(file) {
            anchors.push(file.clone());
        }
        // an added member: the class that is patched
        if crate::core::js_patches::is_members_doc_path(file) && let Some(site) = crate::core::js_patches::site_of_members_line(session, *dl) {
            anchors.extend(site.class_file.into_iter().chain([site.file]).filter(|f| !anchors.contains(f)).collect::<Vec<_>>());
        }
    }
    let copy = crate::core::js_patches::copy_at_cursor(session, file_info, line, character);
    stage_roots(session, &anchors);
    let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
    let mut raw = bridge.get_implementation(path, line, character);
    if let Some(copy) = copy {
        let (copy_line, copy_character) = crate::core::js_patches::to_copy_position(session, path, line, character);
        let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() else { return Some(raw) };
        bridge.flush_copy_of(path);
        raw.extend(bridge.get_implementation(&copy, copy_line, copy_character));
    }
    Some(raw)
}
