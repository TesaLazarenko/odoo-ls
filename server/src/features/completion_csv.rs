//! Completion in the CSV data files of a module: the field names of the header (after `:` and `/` those of the
//! comodel, and `id`), the XML ids of the cells of a `<field>/id` column, the models of `model_id` in `ir.access`.

use lsp_types::{CompletionItem, CompletionItemKind, CompletionList};

use crate::constants::OYarn;
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::file_mgr::FileInfoKey;
use crate::core::symbols::symbol_keys::{ModuleKey, SourceFileKey, SymbolKey};
use crate::features::completion::{add_model_attributes, add_model_name_items, add_xml_id_items};
use crate::features::csv_ast_utils::CsvAstUtils;
use crate::oyarn;
use crate::threads::SessionInfo;
use crate::utils::csv_model_name;

pub struct CsvCompletionFeature;

impl CsvCompletionFeature {
    /// The completion at the position of a CSV file of a module, or `None` when the cursor is in nothing this
    /// completes. The cells before the cursor are those of its line up to it.
    pub fn autocomplete(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey, line: u32, character: u32) -> Option<CompletionList> {
        let SourceFileKey::CsvFile(csv) = file_symbol else { return None };
        let module = session.st().find_module(file_symbol)?;
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let data = session.file_mgr()[file_info].text_document()?.contents().to_string();
        let line_start = data.get(..offset)?.rfind('\n').map_or(0, |index| index + 1);
        let cells = Self::cells_before(&data[line_start..offset]);
        let typed = cells.last()?.as_str();
        let column = cells.len() - 1;
        let stem = std::path::Path::new(&session.st()[csv].path).file_stem()?.to_str()?.to_string();
        let model_name = oyarn!("{}", csv_model_name(&stem));
        let model = session.model_mgr().get_model_key(&model_name)?;
        let base: SymbolKey = session.model_mgr()[model].get_main_symbols(session, Some(module)).next()?.into();
        let mut items = vec![];
        if line_start == 0 {
            Self::complete_header(session, &mut items, module, base, typed);
        } else {
            let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(data.as_bytes());
            let header = reader.headers().ok()?.get(column)?.to_string();
            Self::complete_cell(session, &mut items, file_symbol, module, base, &header, typed, CsvAstUtils::is_access(&session.st()[csv].path));
        }
        (!items.is_empty()).then_some(CompletionList { is_incomplete: false, items })
    }

    /// The cells of a line that ends at the cursor, the last one being typed.
    fn cells_before(prefix: &str) -> Vec<String> {
        let prefix = prefix.trim_start_matches('\u{feff}');
        if prefix.is_empty() {
            return vec![String::new()];
        }
        let mut reader = csv::ReaderBuilder::new().has_headers(false).flexible(true).from_reader(prefix.as_bytes());
        match reader.records().next() {
            Some(Ok(record)) => record.iter().map(str::to_string).collect(),
            _ => vec![String::new()],
        }
    }

    /// The comodel of the relation that the fields `path` of `base` make, `None` if it breaks.
    fn walk(session: &mut SessionInfo, base: SymbolKey, module: ModuleKey, path: &[&str]) -> Option<SymbolKey> {
        let mut walker = DeepFieldEvalWalker::new(base, Some(module));
        for segment in path {
            let current = walker.get_model_symbol(session)?;
            walker.get_model_fields(session, current, segment);
        }
        walker.get_model_symbol(session)
    }

    fn model_name_of(session: &SessionInfo, symbol: SymbolKey) -> Option<OYarn> {
        match symbol {
            SymbolKey::Class(class) => session.st()[class]._model.as_ref().map(|model| model.name.clone()),
            SymbolKey::XmlRecord(record) => session.st().get_declared_model(record).cloned(),
            _ => None,
        }
    }

    fn complete_header(session: &mut SessionInfo, items: &mut Vec<CompletionItem>, module: ModuleKey, base: SymbolKey, typed: &str) {
        let Some(separator) = typed.rfind([':', '/']) else {
            add_model_attributes(session, items, Some(module), base, false, true, false, typed, &None);
            return;
        };
        let (head, last) = (&typed[..separator], &typed[separator + 1..]);
        let path: Vec<&str> = head.split([':', '/']).collect();
        if path.iter().any(|segment| segment.is_empty()) {
            return;
        }
        let Some(comodel) = Self::walk(session, base, module, &path) else { return };
        for name in ["id", ".id"] {
            if name.starts_with(last) {
                items.push(CompletionItem { label: name.to_string(), kind: Some(CompletionItemKind::FIELD), sort_text: Some(format!("_{name}")), ..Default::default() });
            }
        }
        add_model_attributes(session, items, Some(module), comodel, false, true, false, last, &None);
    }

    #[allow(clippy::too_many_arguments)]
    fn complete_cell(session: &mut SessionInfo, items: &mut Vec<CompletionItem>, file_symbol: SourceFileKey, module: ModuleKey, base: SymbolKey, header: &str, typed: &str, is_access: bool) {
        if is_access && header == "model_id" {
            add_model_name_items(session, items, file_symbol, typed);
            return;
        }
        let path: Vec<&str> = header.split([':', '/']).collect();
        let [path @ .., "id"] = path.as_slice() else { return };
        if path.is_empty() || path.iter().any(|segment| segment.is_empty()) {
            return;
        }
        let Some(comodel) = Self::walk(session, base, module, path).and_then(|symbol| Self::model_name_of(session, symbol)) else { return };
        add_xml_id_items(session, items, file_symbol, typed, Some(&comodel));
    }
}
