use lsp_types::{Hover, HoverContents, MarkupContent};
use ruff_python_ast::Expr;
use ruff_text_size::{Ranged, TextRange, TextSize};
use tracing::warn;
use crate::core::evaluation::{Evaluation, ExprOrIdent};
use crate::core::file_mgr::FileInfoKey;
use crate::core::symbols::symbol_keys::{SourceFileKey};
use crate::features::csv_ast_utils::CsvFieldIter;
use crate::features::features_utils::{self, SegmentPick, StringResolution};
use crate::features::goto_utils::{GotoSourceType, GotoUtils};
use crate::features::xml_ast_utils::XmlAstUtils;
use crate::threads::SessionInfo;
use crate::features::ast_utils::AstUtils;


pub struct HoverFeature {}

impl HoverFeature {

    pub fn hover_python(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey, line: u32, character: u32) -> Option<Hover> {
        crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let py_ast = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned()?;
        if let Some(hover) = crate::features::registry_keys::hover_python(session, file_info, line, character) {
            return Some(hover);
        }
        // the key `default_<field>` of a context
        if let Some((fields, range)) = features_utils::context_key_at(session, file_symbol, file_info, offset) {
            let evals = fields.iter().map(|field| Evaluation::eval_from_symbol(session.st(), *field, Some(false))).collect::<Vec<Evaluation>>();
            let uri = session.file_mgr()[file_info].uri.clone();
            let value = features_utils::build_markdown_description(session, Some(file_symbol), Some(&uri), &evals, &None, Some(offset));
            return (!value.is_empty()).then(|| Hover {
                contents: HoverContents::Markup(MarkupContent { kind: lsp_types::MarkupKind::Markdown, value }),
                range: Some(session.file_mgr()[file_info].text_range_to_range(range, session.sync_odoo.encoding)),
            });
        }
        let (analyse_ast_result, range, expr, call_expr) = AstUtils::get_symbols(session, &py_ast, file_symbol, offset as u32);
        // the range is what the answer is about: the name of the attribute and not the whole chain before it, the
        // segment of a path in a string and not the whole string. A client keeps the answer while the pointer is in it
        let range = match &expr {
            Some(ExprOrIdent::Expr(Expr::Attribute(attribute))) if attribute.attr.range().contains_inclusive(TextSize::new(offset as u32)) => Some(attribute.attr.range()),
            Some(ExprOrIdent::Expr(Expr::StringLiteral(string))) if call_expr.is_some() => {
                let uri = session.file_mgr()[file_info].uri.clone();
                match features_utils::resolve_string_symbols(session, file_symbol, &uri, string, call_expr.as_ref(), SegmentPick::Cursor(offset)) {
                    Some(StringResolution::Members(members)) => members.first().map(|(_, segment)| *segment).or(range),
                    _ => range,
                }
            },
            _ => range,
        };
        let evals = analyse_ast_result.evaluations;
        if evals.is_empty() {
            return None;
        };
        let uri = session.file_mgr()[file_info].uri.clone();
        let value = features_utils::build_markdown_description(
            session, Some(file_symbol), Some(&uri), &evals, &call_expr, Some(offset)
        );
        if value.is_empty() {
            return None;
        }
        let range = Some(session.file_mgr()[file_info].text_range_to_range(range.unwrap(), session.sync_odoo.encoding));
        Some(Hover { contents:
            HoverContents::Markup(MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value
            }),
            range
        })
    }

    pub fn hover_xml(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey, line: u32, character: u32) -> Option<Hover> {
        crate::core::file_mgr::FileMgr::ensure_ast(session, file_info);
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let data = session.file_mgr()[file_info].text_document()?.contents().to_string();
        // a file that does not parse is read after the repair of `xml_repair`: the rest of it keeps its hover
        let mut buffer = String::new();
        let Some(tree) = crate::features::xml_repair::parse(&data, &mut buffer) else {
            warn!("Failed to parse XML document for hover at line {}, character {} in file {}", line, character, session.file_mgr()[file_info].uri);
            return None;
        };
        let root = tree.document.root_element();
        let (symbols, range) = XmlAstUtils::get_symbols(session, file_symbol, root, offset, true);
        if symbols.is_empty() {
            return None;
        }
        let evals = symbols.iter()
            .map(|s| Evaluation::eval_from_symbol(session.st(), *s, Some(false))).collect::<Vec<Evaluation>>();
        let uri = session.file_mgr()[file_info].uri.clone();
        let value = features_utils::build_markdown_description(session, Some(file_symbol), Some(&uri), &evals, &None, Some(offset));
        if value.is_empty() {
            return None;
        }
        let range = range.map(|r| session.file_mgr()[file_info].std_range_to_range(&r, session.sync_odoo.encoding));
        Some(Hover { contents:
            HoverContents::Markup(MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value,
            }),
            range,
        })
    }

    /// What a cell names: a field of the header, an XML id, the model or a field of an access. For
    /// any other cell of a record, the field of its column (the header is rarely on screen).
    pub fn hover_csv(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey, line: u32, character: u32) -> Option<Hover> {
        let mut sources = GotoUtils::get_symbols_csv(session, file_symbol, file_info, line, character);
        let mut range = sources.iter().find_map(|source| source.origin_selection_range);
        if sources.is_empty() {
            let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
            let data = session.file_mgr()[file_info].text_document()?.contents().to_string();
            let (header, cell) = HoverFeature::csv_column(&data, offset)?;
            let position = session.file_mgr()[file_info].offset_to_position(header as u32, session.sync_odoo.encoding);
            sources = GotoUtils::get_symbols_csv(session, file_symbol, file_info, position.line, position.character);
            range = Some(session.file_mgr()[file_info].text_range_to_range(cell, session.sync_odoo.encoding));
        }
        // the id of a record comes without the range of its cell
        if range.is_none() {
            let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
            let data = session.file_mgr()[file_info].text_document()?.contents().to_string();
            range = HoverFeature::csv_column(&data, offset)
                .map(|(_, cell)| session.file_mgr()[file_info].text_range_to_range(cell, session.sync_odoo.encoding));
        }
        let evals = sources.iter().filter_map(|source| match source.source {
            GotoSourceType::SymbolKey(symbol) => Some(Evaluation::eval_from_symbol(session.st(), symbol, Some(false))),
            GotoSourceType::Location { .. } => None,
        }).collect::<Vec<Evaluation>>();
        if evals.is_empty() {
            return None;
        }
        let uri = session.file_mgr()[file_info].uri.clone();
        let value = features_utils::build_markdown_description(session, Some(file_symbol), Some(&uri), &evals, &None, None);
        if value.is_empty() {
            return None;
        }
        Some(Hover { contents:
            HoverContents::Markup(MarkupContent {
                kind: lsp_types::MarkupKind::Markdown,
                value,
            }),
            range,
        })
    }

    /// For a cell of a record at `offset`: the start of the header of its column and the range of
    /// the cell. `None` in the header itself, and outside of the cells.
    fn csv_column(content: &str, offset: usize) -> Option<(usize, TextRange)> {
        let mut reader = csv::ReaderBuilder::new().quoting(true).flexible(true).from_reader(content.as_bytes());
        let header = reader.headers().ok()?.clone();
        let headers: Vec<TextRange> = CsvFieldIter::new(&header, content)?.map(|(range, _)| range).collect();
        let cursor = TextSize::new(offset as u32);
        for record in reader.records().flatten() {
            let Some(cells) = CsvFieldIter::new(&record, content) else { continue };
            if let Some((index, (cell, _))) = cells.enumerate().find(|(_, (range, _))| range.contains_inclusive(cursor)) {
                return headers.get(index).map(|header| (header.start().to_usize(), cell));
            }
        }
        None
    }

    pub fn hover_js(session: &mut SessionInfo, file_path: &str, line: u32, character: u32) -> Option<Hover> {
        if let Some(hover) = crate::features::registry_keys::hover_js(session, file_path, line, character) {
            return Some(hover);
        }
        if let Some(file_info) = session.file_mgr().get_file_info(file_path)
            && let Some(hover) = crate::features::orm_strings::hover(session, file_info, line, character)
        {
            return Some(hover);
        }
        let mut text = session.sync_odoo.tsserver_bridge.as_mut()?.get_hover(file_path, line, character);
        // the name of a member in its own patch: the real file shows the form of the members document (`(property) name?: ...`), the
        // class copy the method or the getter that is written there
        let on_member_name = session.file_mgr().get_file_info(file_path).is_some_and(|file_info| {
            let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
            crate::core::js_patches::site_at(session, file_path, offset).is_some_and(|site| site.in_copy && !site.assigned.iter().any(|place| place.start().to_usize() <= offset && offset <= place.end().to_usize()))
                && crate::core::js_patches::copy_at_cursor(session, file_info, line, character).is_some()
        });
        // inside a patch the real file types `super.x()` and what comes of it as `any`: the class copy knows
        let wants_copy = (on_member_name && text.as_deref().is_some_and(|text| text.contains("(property)") || text.contains("?:")))
            || text.as_deref().is_none_or(|text| text.trim_end().ends_with(": any\n```") || text.trim_end().ends_with("any\n```"));
        if wants_copy
            && let Some(file_info) = session.file_mgr().get_file_info(file_path)
            && let Some(copy) = crate::core::js_patches::copy_at_cursor(session, file_info, line, character)
            && let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut()
        {
            bridge.flush_copy_of(file_path);
            let (copy_line, copy_character) = crate::core::js_patches::to_copy_position(session, file_path, line, character);
            let bridge = session.sync_odoo.tsserver_bridge.as_mut()?;
            if let Some(from_copy) = bridge.get_hover(&copy, copy_line, copy_character) {
                text = Some(from_copy);
            }
        }
        let text = text.map(|hover| crate::core::js_patches::clean_names(session, Some(file_path), &hover));
        text.map(|hover| Hover { contents: HoverContents::Markup(MarkupContent { kind: lsp_types::MarkupKind::Markdown, value: hover }), range: None })
    }
}
