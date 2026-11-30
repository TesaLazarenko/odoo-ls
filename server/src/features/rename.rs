//! `textDocument/prepareRename` and `textDocument/rename`: a symbol of the workspace (function,
//! class, variable, field, model name) renamed with all its references, in Python, XML and CSV.

use std::collections::HashMap;

use lsp_types::{
    Location, PrepareRenameResponse, Range, RenameParams, TextDocumentPositionParams, TextEdit, Uri, WorkspaceEdit,
};

use crate::constants::SymType;
use crate::core::entry_point::EntryPointType;
use crate::core::file_mgr::FileMgr;
use crate::core::symbols::symbol_keys::SymbolKey;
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
        for location in locations.iter().chain(std::iter::once(&Location { uri: position.text_document.uri.clone(), range: target.range })) {
            let path = FileMgr::uri2pathname(location.uri.as_str());
            let text = texts.entry(path.clone()).or_insert_with(|| Self::text_of(session, &path));
            let Some(text) = text.as_deref() else { continue };
            let Some(range) = Self::name_range(text, location.range, &target.name, target.model) else { continue };
            let edits = changes.entry(location.uri.clone()).or_default();
            if !edits.iter().any(|edit| edit.range == range) {
                edits.push(TextEdit { range, new_text: params.new_name.clone() });
            }
        }
        Some(WorkspaceEdit { changes: Some(changes), document_changes: None, change_annotations: None })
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
        // a model name: the whole string around the cursor
        let model_names: Vec<String> = symbols.iter().filter_map(|&symbol| match symbol {
            SymbolKey::Class(class) if symbol.typ() == SymType::CLASS => session.st()[class]._model.as_ref().map(|m| m.name.to_string()),
            _ => None,
        }).collect();
        let quoted = Self::quoted_around(&text, offset);
        let (name, start, end, model) = match quoted {
            Some((q_start, q_end)) if model_names.iter().any(|m| text.get(q_start..q_end) == Some(m.as_str())) => (text[q_start..q_end].to_string(), q_start, q_end, true),
            _ if !identifier.is_empty() => (identifier, start, end, false),
            _ => return None,
        };
        let range = session.file_mgr()[file.info].text_range_to_range(
            ruff_text_size::TextRange::new(ruff_text_size::TextSize::new(start as u32), ruff_text_size::TextSize::new(end as u32)),
            session.sync_odoo.encoding,
        );
        Some(Target { name, range, model })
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
    /// quotes, or the segment of a dotted path (`'partner_id.name'`). `None` when it is not there.
    fn name_range(text: &str, range: Range, name: &str, model: bool) -> Option<Range> {
        let line_text = text.lines().nth(range.start.line as usize)?;
        if range.start.line != range.end.line {
            return None;
        }
        // positions are counted as the client asked them: assume UTF-8/UTF-16 alike for ASCII names
        let chars: Vec<char> = line_text.chars().collect();
        let (from, to) = (range.start.character as usize, (range.end.character as usize).min(chars.len()));
        let slice: String = chars.get(from..to)?.iter().collect();
        let at = |start: usize| Range {
            start: lsp_types::Position { line: range.start.line, character: (from + start) as u32 },
            end: lsp_types::Position { line: range.start.line, character: (from + start + name.chars().count()) as u32 },
        };
        if slice == name {
            return Some(range);
        }
        let inner = slice.trim_matches(|c| c == '\'' || c == '"');
        let quote = slice.chars().take_while(|&c| c == '\'' || c == '"').count();
        if inner == name {
            return Some(at(quote));
        }
        if !model {
            // `obj.name` (an attribute expression), `'partner_id.name'` (a field path): the last
            // whole-word occurrence
            let is_name = |c: char| c.is_alphanumeric() || c == '_';
            let found = slice.match_indices(name).filter(|(index, _)| {
                !slice[..*index].chars().next_back().is_some_and(is_name) && !slice[index + name.len()..].chars().next().is_some_and(is_name)
            }).last();
            if let Some((index, _)) = found {
                return Some(at(slice[..index].chars().count()));
            }
        }
        None
    }
}
