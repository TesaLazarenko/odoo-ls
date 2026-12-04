use crate::{
    Sy, constants::OYarn, core::{
        evaluation_utils::DeepFieldEvalWalker, file_mgr::FileMgr, symbols::{
            symbol_keys::{CsvFileKey, ModuleKey}
        }
    }, features::{csv_ast_utils::{access_cell, split_csv_xml_ids, CsvAstUtils, CsvFieldIter}, references::ReferenceTarget}, oyarn, threads::SessionInfo
};
use csv::{Reader, StringRecord};
use lsp_types::{Location, Uri};

pub struct CsvAstReferenceVisitor {}

impl CsvAstReferenceVisitor {

    pub fn search_target(session: &mut SessionInfo, file_symbol: CsvFileKey, csv_reader: &mut Reader<&[u8]>, model_name: Option<&OYarn>, target: &ReferenceTarget, content: &str) -> Vec<Location> {
        let path = session.st()[file_symbol].path.clone();
        let module = session.st().find_module(file_symbol);
        Self::search_file(session, &path, module, csv_reader, model_name, target, content)
    }

    /// The references in the data file `path` of a module, the records of which are of `model_name`: the fields of the
    /// headers (of symbols), the XML ids of the cells (of a string).
    pub fn search_file(session: &mut SessionInfo, path: &str, module: Option<ModuleKey>, csv_reader: &mut Reader<&[u8]>, model_name: Option<&OYarn>, target: &ReferenceTarget, content: &str) -> Vec<Location> {
        let mut results = vec![];
        let uri = FileMgr::pathname2uri(path);
        let mut headers = vec![];
        if csv_reader.has_headers()
            && let Ok(header) = csv_reader.headers()
            && let Some(fields) = CsvFieldIter::new(header, content)
        {
            for (range, h) in fields {
                headers.push(oyarn!("{}", h));
                let ReferenceTarget::Symbols(target_syms) = target else { continue };
                if h.is_empty() { continue; }
                let Some(model_name) = model_name else {continue;};
                let Some(model) = session.model_mgr().get_model_key(model_name) else {return vec![];};
                let Some(main_symbol) = session.model_mgr()[model].get_main_symbols(session, module).next() else {return results;};
                // each field of the path, on the model of the one before
                let mut walker = DeepFieldEvalWalker::new(main_symbol.into(), module);
                let mut start = range.start().to_usize() + usize::from(content.as_bytes().get(range.start().to_usize()) == Some(&b'"'));
                for segment in h.split([':', '/']) {
                    let Some(base) = walker.get_model_symbol(session) else { break };
                    let symbols = walker.get_model_fields(session, base, segment);
                    if symbols.iter().any(|sym| target_syms.contains(sym)) {
                        results.push(Location {
                            uri: uri.clone(),
                            range: FileMgr::std_range_to_range(session, path, &(start..start + segment.len())),
                        });
                    }
                    start += segment.len() + 1;
                }
            }
        }
        if let ReferenceTarget::Symbols(target_syms) = target && CsvAstUtils::is_access(path) {
            for record in csv_reader.records().flatten() {
                let Some(cells) = CsvFieldIter::new(&record, content) else { continue };
                for cell in access_cell(session, &headers, cells, content) {
                    if cell.symbols(session, module).iter().any(|symbol| target_syms.contains(symbol)) {
                        results.push(Location { uri: uri.clone(), range: FileMgr::std_range_to_range(session, path, &cell.range) });
                    }
                }
            }
        }
        if let ReferenceTarget::String(search_str) = target {
            let module_name = module.map(|m| session.st()[m].name.clone()).unwrap_or_else(|| Sy!(""));
            for record in csv_reader.records().flatten() {
                Self::search_in_record(session, &module_name, &uri, path, &headers, &record, search_str, content, &mut results);
            }
        }
        results
    }

    #[allow(clippy::too_many_arguments)]
    fn search_in_record(session: &mut SessionInfo, module_name: &str, uri: &Uri, path: &str, headers: &[OYarn], record: &StringRecord, search_str: &str, content: &str, results: &mut Vec<Location>) {
        let Some(field_iter) = CsvFieldIter::new(record, content) else { return };
        for (idx, (range, field)) in field_iter.enumerate() {
            // values past the header are dropped by Odoo
            let Some(header) = headers.get(idx) else { break };
            if header != "id" && !header.ends_with(":id") && !header.ends_with("/id") {
                continue;
            }
            // several in the cell of an x2many field
            for (id, id_range) in split_csv_xml_ids(field, content, range.start()) {
                let same = match id.contains('.') {
                    true => id == search_str,
                    false => search_str.strip_prefix(module_name).and_then(|rest| rest.strip_prefix('.')) == Some(id),
                };
                if same {
                    results.push(Location {
                        uri: uri.clone(),
                        range: FileMgr::text_range_to_range(session, path, id_range),
                    });
                }
            }
        }
    }
}
