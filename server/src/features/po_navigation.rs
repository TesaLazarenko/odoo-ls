//! Go-to-definition from the references of gettext catalogues (`.po`/`.pot`).
//!
//! Odoo writes the source of a translation in `#:` comments:
//! `#: model:ir.model.fields,field_description:mod.field_model__field` points at an XML id (often one the registry
//! generates for a field or a model), and `#: code:addons/<module>/<path>:<line>` at a line of a file of the module.

use std::path::{Component, Path};

use lsp_types::{GotoDefinitionResponse, LocationLink, Position, Range};
use ruff_text_size::{TextRange, TextSize};

use crate::constants::OYarn;
use crate::core::file_mgr::{FileInfoKey, FileMgr};
use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::symbol_keys::{ModuleKey, SymbolKey, XmlId};
use crate::features::goto_utils::{GotoSource, GotoSourceType, GotoUtils};
use crate::features::xml_ast_utils::XmlAstUtils;
use crate::threads::SessionInfo;
use crate::utils::PathSanitizer;

pub struct PoNavigation;

/// A `model:<model>,<field>:<module>.<xml_id>` reference (or `model_terms:`), with the byte ranges of its names in the file.
pub struct PoRecordReference<'t> {
    pub model: (&'t str, std::ops::Range<usize>),
    pub field: (&'t str, std::ops::Range<usize>),
    pub module: &'t str,
    /// The XML id, without its module.
    pub id: (&'t str, std::ops::Range<usize>),
}

enum PoReference {
    /// `model:` / `model_terms:`: the qualified XML id after the second colon.
    XmlId(String),
    /// `code:addons/<module>/<path>:<line>`.
    Code { module: String, path: String, line: Option<u32> },
}

impl PoNavigation {

    pub fn definition(
        session: &mut SessionInfo,
        file_info: FileInfoKey,
        line: u32,
        character: u32,
    ) -> Option<GotoDefinitionResponse> {
        let text = session.file_mgr()[file_info].text_document()?.contents().to_string();
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let (reference, range) = Self::reference_at(&text, offset)?;
        let origin = session.file_mgr()[file_info].text_range_to_range(
            TextRange::new(TextSize::new(range.start as u32), TextSize::new(range.end as u32)),
            session.sync_odoo.encoding,
        );
        let mut links = match &reference {
            PoReference::XmlId(xml_id) => Self::xml_id_links(session, xml_id, &origin),
            PoReference::Code { module, path, line } => Self::code_links(session, module, path, *line, &origin),
        };
        GotoUtils::dedup_locations(&mut links);
        Some(GotoDefinitionResponse::Link(links))
    }

    /// The token of a `#:` line under `offset`, with its byte range in the file.
    fn reference_at(text: &str, offset: usize) -> Option<(PoReference, std::ops::Range<usize>)> {
        let offset = offset.min(text.len());
        let line_start = text[..offset].rfind('\n').map_or(0, |index| index + 1);
        let line_end = text[offset..].find('\n').map_or(text.len(), |index| offset + index);
        let line = &text[line_start..line_end];
        let (token, start) = Self::line_tokens(line, line_start)
            .find(|(token, start)| offset >= *start && offset <= start + token.len())?;
        Some((Self::parse_reference(token)?, start..start + token.len()))
    }

    /// The references of the `#:` line `line`, separated by spaces, with their offset in the file, where the line is at
    /// `line_start`. Nothing for another line.
    fn line_tokens(line: &str, line_start: usize) -> impl Iterator<Item = (&str, usize)> {
        let references = line.trim_start().strip_prefix("#:").unwrap_or_default();
        references.split_ascii_whitespace().map(move |token| {
            // `token` is a part of `line`
            (token, line_start + (token.as_ptr() as usize - line.as_ptr() as usize))
        })
    }

    /// The references to records of the whole catalogue `text`.
    pub fn record_references(text: &str) -> impl Iterator<Item = PoRecordReference<'_>> {
        let start_of = move |part: &str| part.as_ptr() as usize - text.as_ptr() as usize;
        text.split('\n')
            .flat_map(move |line| Self::line_tokens(line, start_of(line)))
            .filter_map(move |(token, _)| {
                let rest = token.strip_prefix("model:").or_else(|| token.strip_prefix("model_terms:"))?;
                let (names, xml_id) = rest.split_once(':')?;
                let (model, field) = names.split_once(',')?;
                let (module, id) = xml_id.split_once('.')?;
                let spot = |part: &'_ str| start_of(part)..start_of(part) + part.len();
                Some(PoRecordReference {
                    model: (model, spot(model)),
                    field: (field, spot(field)),
                    module,
                    id: (id, spot(id)),
                })
            })
    }

    /// The catalogues of `module`, in its `i18n` and `i18n_extra` folders.
    pub fn catalogues(session: &SessionInfo, module: ModuleKey) -> Vec<String> {
        let path = session.st()[module].path.clone();
        let mut files: Vec<String> = ["i18n", "i18n_extra"]
            .iter()
            .filter_map(|folder| std::fs::read_dir(Path::new(path.as_str()).join(folder)).ok())
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("po") || extension.eq_ignore_ascii_case("pot"))
            })
            .map(|path| path.sanitize())
            .collect();
        files.sort();
        files
    }

    fn parse_reference(token: &str) -> Option<PoReference> {
        if let Some(rest) = token.strip_prefix("model:").or_else(|| token.strip_prefix("model_terms:")) {
            let (_, xml_id) = rest.split_once(':')?;
            return (!xml_id.is_empty()).then(|| PoReference::XmlId(xml_id.to_string()));
        }
        let rest = token.strip_prefix("code:")?.strip_prefix("addons/")?;
        let (module, file) = rest.split_once('/')?;
        if module.is_empty() || file.is_empty() {
            return None;
        }
        let (path, line) = match file.rsplit_once(':') {
            Some((path, number)) if !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()) => {
                (path, number.parse::<u32>().ok())
            }
            _ => (file, None),
        };
        if path.is_empty() {
            return None;
        }
        Some(PoReference::Code { module: module.to_string(), path: path.to_string(), line })
    }

    fn xml_id_links(session: &mut SessionInfo, xml_id: &str, origin: &Range) -> Vec<LocationLink> {
        let mut links = vec![];
        for symbol in Self::resolve_xml_id(session, xml_id) {
            let source = GotoSource {
                source: GotoSourceType::SymbolKey(symbol),
                origin_selection_range: Some(*origin),
            };
            links.extend(GotoUtils::goto_source_to_location(session, &source));
        }
        links
    }

    pub fn resolve_xml_id(session: &mut SessionInfo, xml_id: &str) -> Vec<SymbolKey> {
        let Some((module_name, local_id)) = xml_id.split_once('.') else {
            return vec![];
        };
        let Some(module) = session.sync_odoo.modules.get(module_name).copied().and_then(|module| module.upgrade(session.st())) else {
            return vec![];
        };
        let declared: Vec<XmlId> = {
            let st = session.st();
            ModuleSymbol::get_xml_id(st, module, local_id)
                .map(|ids| ids.iter_valid(st).collect())
                .unwrap_or_default()
        };
        let mut symbols: Vec<SymbolKey> = declared.into_iter().filter_map(Self::xml_id_symbol).collect();
        if !symbols.is_empty() {
            return symbols;
        }
        // `model_<model>`: the `ir.model` record the registry creates for the model
        if local_id.starts_with("model_")
            && let Some(model_name) = session.model_mgr().model_of_xml_id(local_id)
            && let Some(model_key) = session.model_mgr().get_model_key(&model_name)
        {
            symbols = session.model_mgr()[model_key]
                .get_model_symbols(session.st(), None)
                .map(SymbolKey::from)
                .collect();
            if !symbols.is_empty() {
                return symbols;
            }
        }
        // `field_<model>__<field>`: the `ir.model.fields` record the registry creates for a field
        if let Some(rest) = local_id.strip_prefix("field_")
            && let Some((model_spelled, field_name)) = rest.split_once("__")
        {
            for model_name in Self::models_named(session, model_spelled) {
                symbols.extend(XmlAstUtils::resolve_member_on_model(session, model_name.as_str(), field_name, None, false));
            }
            if !symbols.is_empty() {
                return symbols;
            }
        }
        // `selection__<model>__<field>__<value>`: the field whose selection holds the value
        if let Some(rest) = local_id.strip_prefix("selection__") {
            let models: Vec<(String, OYarn)> = session.model_mgr().iter_models()
                .map(|(name, _)| (name.replace('.', "_"), name.clone()))
                .collect();
            for (spelled, model_name) in models {
                let prefix = format!("{spelled}__");
                let Some(tail) = rest.strip_prefix(&prefix) else { continue };
                let mut cuts: Vec<usize> = tail.match_indices("__").map(|(index, _)| index).collect();
                cuts.push(tail.len());
                for cut in cuts.into_iter().rev() {
                    let field_name = &tail[..cut];
                    if field_name.is_empty() {
                        continue;
                    }
                    let found = XmlAstUtils::resolve_member_on_model(session, model_name.as_str(), field_name, None, false);
                    if !found.is_empty() {
                        return found;
                    }
                }
            }
        }
        vec![]
    }

    fn xml_id_symbol(xml_id: XmlId) -> Option<SymbolKey> {
        match xml_id {
            XmlId::XmlRecord(key) => Some(key.into()),
            XmlId::PythonClass(key) => Some(key.into()),
            XmlId::XmlMenuItem(key) => Some(key.into()),
            XmlId::XmlTemplate(key) => Some(key.into()),
            XmlId::XmlAsset(key) => Some(key.into()),
            XmlId::XmlDelete(_) => None,
        }
    }

    fn models_named(session: &SessionInfo, spelled: &str) -> Vec<OYarn> {
        session.model_mgr().iter_models()
            .filter(|(name, _)| name.replace('.', "_") == spelled)
            .map(|(name, _)| name.clone())
            .collect()
    }

    fn code_links(
        session: &mut SessionInfo,
        module: &str,
        relative: &str,
        line: Option<u32>,
        origin: &Range,
    ) -> Vec<LocationLink> {
        let Some(module_key) = session.sync_odoo.modules.get(module).copied().and_then(|module| module.upgrade(session.st())) else {
            return vec![];
        };
        let module_path = session.st()[module_key].path.clone();
        let relative = Path::new(relative);
        if relative.is_absolute() || relative.components().any(|component| matches!(component, Component::ParentDir)) {
            return vec![];
        }
        let target = Path::new(&module_path).join(relative).sanitize();
        if !Path::new(&target).is_file() {
            return vec![];
        }
        // Odoo writes the line as a 1-based number (`0` when it has none)
        let line = line.filter(|&line| line > 0).map_or(0, |line| line - 1);
        let range = Range { start: Position::new(line, 0), end: Position::new(line, 0) };
        vec![LocationLink {
            origin_selection_range: Some(*origin),
            target_uri: FileMgr::pathname2uri(&target),
            target_selection_range: range,
            target_range: range,
        }]
    }
}
