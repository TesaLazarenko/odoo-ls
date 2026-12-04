use ruff_python_ast::ExprStringLiteral;
use ruff_text_size::{TextRange, TextSize};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SymbolKey};
use crate::features::ast_utils::AstUtils;

use crate::threads::SessionInfo;

use super::string_resolution::SegmentPick;

/// The model the field paths `paths` lead to from `model`, one after the other.
pub(super) fn comodel_at(session: &mut SessionInfo, model: ModelSymbolKey, from_module: Option<ModuleKey>, paths: &[&str]) -> Option<ModelSymbolKey> {
    let mut walker = DeepFieldEvalWalker::new(model.into(), from_module);
    for name in paths.iter().flat_map(|path| path.split('.')) {
        let base = walker.get_model_symbol(session)?;
        walker.get_model_fields(session, base, name);
    }
    walker.get_model_symbol(session)?.as_model_symbol_key()
}

pub(super) fn find_nested_fields(
    session: &mut SessionInfo,
    base_symbol: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    pick: SegmentPick,
) -> Vec<(SymbolKey, TextRange)> {
    find_nested_fields_in(session, base_symbol, from_module, string, string.value.to_str().len(), pick)
}

/// The fields of the path made of the first `path_len` bytes of `string` (`'total'` of
/// `'total:sum'`), with the range of each segment.
pub(super) fn find_nested_fields_in(
    session: &mut SessionInfo,
    base_symbol: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    path_len: usize,
    pick: SegmentPick,
) -> Vec<(SymbolKey, TextRange)> {
    find_nested_fields_at(session, base_symbol, from_module, string, 0..path_len, '.', pick)
}

/// The fields of the path at `path` of `string`, the names of which `separator` separates, with the range of each.
pub(super) fn find_nested_fields_at(
    session: &mut SessionInfo,
    base_symbol: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    path: std::ops::Range<usize>,
    separator: char,
    pick: SegmentPick,
) -> Vec<(SymbolKey, TextRange)> {
    if let SymbolKey::Class(class) = base_symbol.into()
    && session.st()[class]._model.is_none() {
        return vec![];
    }
    // Fields of the path, as (start, end) indexes in the string
    let Some(field_name) = string.value.to_str().get(path.clone()) else {
        return vec![];
    };
    let mut segments = vec![];
    let mut segment_start = path.start;
    for name in field_name.split(separator) {
        segments.push((segment_start, segment_start + name.len()));
        segment_start += name.len() + 1;
    }
    let cursor_index = match pick {
        SegmentPick::All => None,
        SegmentPick::Cursor(offset) => {
            let Some(cursor) = AstUtils::index_in_string(string, TextSize::new(offset as u32)) else {
                return vec![]; // Offset is in between implicitly concatenated string parts, or string contains escape sequences
            };
            // The cursor belongs to a field up to the dot after it
            let Some(idx) = segments.iter().position(|&(start, end)| start <= cursor && cursor <= end) else {
                return vec![];
            };
            Some(idx)
        }
    };
    let mut results = vec![];
    let mut deep_field_walker = DeepFieldEvalWalker::new(base_symbol.into(), from_module);
    for (idx, field_sub_name) in field_name.split(separator).map(|x| x.to_string()).enumerate() {
        let Some(base_symbol) = deep_field_walker.get_model_symbol(session) else {
            break;
        };
        let field_symbols = deep_field_walker.get_model_fields(session, base_symbol, &field_sub_name);
        let (start, end) = segments[idx];
        let segment_range = AstUtils::range_in_file(string, start, end);
        match pick {
            SegmentPick::All => {
                // Not found in the file (escapes, split between parts): do nothing
                if let Some(segment_range) = segment_range {
                    results.extend(field_symbols.into_iter().map(|f| (f, segment_range)));
                }
            },
            SegmentPick::Cursor(_) if cursor_index == Some(idx) => {
                let segment_range = segment_range.unwrap_or(string.range);
                return field_symbols.into_iter().map(|f| (f, segment_range)).collect();
            },
            SegmentPick::Cursor(_) => {},
        }
    }
    results
}
