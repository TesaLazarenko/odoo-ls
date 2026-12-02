//! `textDocument/prepareRename` and `textDocument/rename`: a symbol of the workspace (function,
//! class, variable, field, model name) renamed with all its references, in Python, XML and CSV.

use std::collections::HashMap;

use lsp_types::{
    Location, PrepareRenameResponse, Range, RenameParams, TextDocumentPositionParams, TextEdit, Uri, WorkspaceEdit,
};

use crate::constants::SymType;
use crate::core::entry_point::EntryPointType;
use crate::core::file_mgr::{offset_to_position_with_line_index, position_to_offset_with_line_index, FileMgr};
use ruff_source_file::{LineIndex, PositionEncoding};
use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::symbol_keys::{SourceFileKey, SymbolKey};
use crate::features::goto_utils::GotoSourceType;
use crate::features::lsp_requests::opened_file;
use crate::features::references::ReferenceFeature;
use crate::threads::SessionInfo;

pub struct RenameFeature;

/// What is renamed: the name as it is spelled, and whether it is a model name (dots allowed).
struct Target {
    name: String,
    range: Range,
    model: bool,
}

impl RenameFeature {
    pub fn prepare(session: &mut SessionInfo, params: TextDocumentPositionParams) -> Option<PrepareRenameResponse> {
        let target = Self::target(session, &params)?;
        Some(PrepareRenameResponse::RangeWithPlaceholder { range: target.range, placeholder: target.name })
    }

    pub fn rename(session: &mut SessionInfo, params: RenameParams) -> Option<WorkspaceEdit> {
        let position = &params.text_document_position;
        let target = Self::target(session, position)?;
        let valid = if target.model {
            !params.new_name.is_empty() && params.new_name.split('.').all(Self::is_identifier)
        } else {
            Self::is_identifier(&params.new_name)
        };
        if !valid {
            return None;
        }
        let file = opened_file(session, &position.text_document.uri)?;
        let locations = ReferenceFeature::get_references(session, file.symbol?, file.info, position.position.line, position.position.character)?;
        let mut changes: HashMap<Uri, Vec<TextEdit>> = HashMap::new();
        let mut texts: HashMap<String, Option<String>> = HashMap::new();
        let mut edit_at = |session: &SessionInfo, location: &Location, name: &str, new_name: &str, model: bool| {
            let path = FileMgr::uri2pathname(location.uri.as_str());
            let text = texts.entry(path.clone()).or_insert_with(|| Self::text_of(session, &path));
            let Some(text) = text.as_deref() else { return };
            let Some(range) = Self::name_range(text, location.range, name, model, session.sync_odoo.encoding) else { return };
            let edits = changes.entry(location.uri.clone()).or_default();
            if !edits.iter().any(|edit| edit.range == range) {
                edits.push(TextEdit { range, new_text: new_name.to_string() });
            }
        };
        for location in locations.iter().chain(std::iter::once(&Location { uri: position.text_document.uri.clone(), range: target.range })) {
            edit_at(session, location, &target.name, &params.new_name, target.model);
        }
        // the XML id `model_<name>` Odoo gives the `ir.model` record of a model, in each module
        // declaring or extending it (`ref="model_x"`, `model_id:id` of a CSV, `env.ref`)
        if target.model {
            let old_id = format!("model_{}", target.name.replace('.', "_"));
            let new_id = format!("model_{}", params.new_name.replace('.', "_"));
            for location in Self::model_xml_id_references(session, &target.name, &old_id) {
                edit_at(session, &location, &old_id, &new_id, false);
            }
        }
        Some(WorkspaceEdit { changes: Some(changes), document_changes: None, change_annotations: None })
    }

    /// The uses of the XML id `xml_id` (`model_<name>`) of the model `model_name` in each module
    /// that has a class of the model.
    fn model_xml_id_references(session: &mut SessionInfo, model_name: &str, xml_id: &str) -> Vec<Location> {
        let Some(model) = session.model_mgr().get_model_key(model_name) else { return vec![] };
        let mut modules: Vec<_> = session.model_mgr()[model].get_model_symbols(session.st(), None)
            .filter_map(|symbol| symbol.as_class_key())
            .filter_map(|class| session.st().find_module(class))
            .collect();
        modules.sort();
        modules.dedup();
        let mut locations = vec![];
        for module in modules {
            // only where the module has the id (a class of the model registers it)
            if ModuleSymbol::get_xml_id(session.st(), module, xml_id).is_some_and(|ids| !ids.is_empty(session.st())) {
                locations.extend(ReferenceFeature::xml_id_references(session, module, xml_id).unwrap_or_default());
            }
        }
        locations
    }

    fn is_identifier(name: &str) -> bool {
        let mut chars = name.chars();
        chars.next().is_some_and(|c| c.is_alphabetic() || c == '_') && chars.all(|c| c.is_alphanumeric() || c == '_')
    }

    /// The name at the position, if it is a symbol of the workspace: an identifier, or the model
    /// name of a string (`'res.partner'`).
    fn target(session: &mut SessionInfo, params: &TextDocumentPositionParams) -> Option<Target> {
        let file = opened_file(session, &params.text_document.uri)?;
        let file_symbol = file.symbol?;
        let text = session.file_mgr()[file.info].text_document()?.contents().to_string();
        let offset = session.file_mgr()[file.info].position_to_offset(params.position.line, params.position.character, session.sync_odoo.encoding);
        let definitions = ReferenceFeature::definition_sources(session, file_symbol, file.info, params.position.line, params.position.character)?;
        let symbols: Vec<SymbolKey> = definitions.iter().filter_map(|d| match d.source {
            GotoSourceType::SymbolKey(symbol) => Some(symbol),
            _ => None,
        }).collect();
        // only what the workspace declares (or a file opened on its own): not Python, not a
        // library, not Odoo itself
        let editable = |session: &SessionInfo, symbol: SymbolKey| {
            let Some(file) = session.st().get_file(symbol) else { return false };
            let entry = session.st().get_entry(file);
            let typ = session.ep_mgr()[entry].typ();
            !session.st().is_external(file.into())
                && (session.st().in_workspace(file.into()) || matches!(typ, EntryPointType::CUSTOM | EntryPointType::UNTITLED))
        };
        if symbols.is_empty() || !symbols.iter().all(|&symbol| editable(session, symbol)) {
            return None;
        }
        let is_name = |c: char| c.is_alphanumeric() || c == '_';
        let start = text[..offset.min(text.len())].char_indices().rev().take_while(|(_, c)| is_name(*c)).last().map_or(offset, |(i, _)| i);
        let end = offset + text[offset.min(text.len())..].chars().take_while(|c| is_name(*c)).map(char::len_utf8).sum::<usize>();
        let identifier = text.get(start..end)?.to_string();
        // a model name: the whole string around the cursor, in a data file also the whole text
        let model_names: Vec<String> = symbols.iter().filter_map(|&symbol| match symbol {
            SymbolKey::Class(class) if symbol.typ() == SymType::CLASS => session.st()[class]._model.as_ref().map(|m| m.name.to_string()),
            SymbolKey::XmlRecord(record) => session.st().get_declared_model(record).map(|name| name.to_string()),
            _ => None,
        }).collect();
        let is_python = matches!(file_symbol, SourceFileKey::File(_) | SourceFileKey::PythonPackage(_) | SourceFileKey::Module(_));
        let model_range = Self::quoted_around(&text, offset).into_iter().chain((!is_python).then(|| Self::dotted_around(&text, offset)))
            .find(|&(from, to)| model_names.iter().any(|model| text.get(from..to) == Some(model.as_str())));
        let (name, start, end, model) = match model_range {
            Some((from, to)) => (text[from..to].to_string(), from, to, true),
            None if !identifier.is_empty() => (identifier, start, end, false),
            None => return None,
        };
        // Only the name of the symbol is renamed, not another word of what leads to it: the module of an XML id, a part
        // of the name of a model, `CDATA`. (In Python a name may be another one: `import a as b`.)
        if !model {
            let names = ReferenceFeature::spelled_names_of(session, &symbols);
            let is_xml_id = symbols.iter().any(|symbol| symbol.as_xml_data_key().is_some());
            if (!is_python || is_xml_id) && !names.contains(&name) {
                return None;
            }
        }
        let range = session.file_mgr()[file.info].text_range_to_range(
            ruff_text_size::TextRange::new(ruff_text_size::TextSize::new(start as u32), ruff_text_size::TextSize::new(end as u32)),
            session.sync_odoo.encoding,
        );
        Some(Target { name, range, model })
    }

    /// The dotted name around `offset`.
    fn dotted_around(text: &str, offset: usize) -> (usize, usize) {
        let offset = offset.min(text.len());
        let is_part = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
        let start = text[..offset].char_indices().rev().take_while(|(_, c)| is_part(*c)).last().map_or(offset, |(i, _)| i);
        let end = offset + text[offset..].chars().take_while(|c| is_part(*c)).map(char::len_utf8).sum::<usize>();
        (start, end)
    }

    /// The content of the string literal around `offset`, on its line.
    fn quoted_around(text: &str, offset: usize) -> Option<(usize, usize)> {
        let line_start = text[..offset.min(text.len())].rfind('\n').map_or(0, |i| i + 1);
        let line_end = text[offset.min(text.len())..].find('\n').map_or(text.len(), |i| offset + i);
        let line = &text[line_start..line_end];
        let at = offset - line_start;
        for quote in ['\'', '"'] {
            if let (Some(before), Some(after)) = (line[..at].rfind(quote), line[at..].find(quote)) {
                return Some((line_start + before + 1, line_start + at + after));
            }
        }
        None
    }

    fn text_of(session: &SessionInfo, path: &str) -> Option<String> {
        session.file_mgr().get_file_info(path)
            .and_then(|info| session.file_mgr()[info].text_document().map(|td| td.contents().to_string()))
            .or_else(|| std::fs::read_to_string(path).ok())
    }

    /// The range of `name` in the reference at `range`: the reference itself, the inside of its
    /// quotes, or the segment of a dotted path (`'partner_id.name'`). `None` when it is not there. Positions are
    /// counted in the units the client asked for (`encoding`), the text searched in bytes.
    fn name_range(text: &str, range: Range, name: &str, model: bool, encoding: PositionEncoding) -> Option<Range> {
        let index = LineIndex::from_source_text(text);
        let offset = |position: lsp_types::Position| position_to_offset_with_line_index(&index, text, position.line, position.character, encoding);
        let (from, to) = (offset(range.start), offset(range.end).min(text.len()));
        let slice = text.get(from..to)?;
        let at = |start: usize| Range {
            start: offset_to_position_with_line_index(&index, text, from + start, encoding),
            end: offset_to_position_with_line_index(&index, text, from + start + name.len(), encoding),
        };
        if slice == name {
            return Some(range);
        }
        let inner = slice.trim_matches(['\'', '"']);
        let quote = slice.len() - slice.trim_start_matches(['\'', '"']).len();
        if inner == name {
            return Some(at(quote));
        }
        // the text of a field, `<![CDATA[res.partner]]>`
        if let Some(text) = slice.strip_prefix("<![CDATA[").and_then(|text| text.strip_suffix("]]>"))
            && text.trim() == name {
                return Some(at("<![CDATA[".len() + text.len() - text.trim_start().len()));
            }
        if !model {
            // `obj.name` (an attribute expression), `'partner_id.name'` (a field path): the last
            // whole-word occurrence
            let is_name = |c: char| c.is_alphanumeric() || c == '_';
            let found = slice.match_indices(name).filter(|(index, _)| {
                !slice[..*index].chars().next_back().is_some_and(is_name) && !slice[index + name.len()..].chars().next().is_some_and(is_name)
            }).last();
            if let Some((index, _)) = found {
                return Some(at(index));
            }
        }
        None
    }
}
