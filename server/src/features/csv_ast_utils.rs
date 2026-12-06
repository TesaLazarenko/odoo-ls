use std::cell::RefCell;

use csv::{Reader, StringRecord};
use csv_core::ReadFieldResult;
use lsp_types::Range;
use ruff_text_size::{TextRange, TextSize};

use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::file_mgr::FileInfoKey;
use crate::core::symbols::storage::xml::xml_field_symbol::XmlFieldName;
use crate::core::symbols::symbol_keys::CsvFileKey;
use crate::features::goto_utils::{GotoSource, GotoSourceType};
use crate::features::xml_expressions::{self, FieldMention};
use crate::utils::range_to_text_range;
use crate::{
    constants::OYarn,
    core::{
        odoo::SyncOdoo,
        symbols::symbol_keys::{ModuleKey, SymbolKey},
    },
    oyarn,
    threads::SessionInfo,
};

/// `Position::byte()` can point at the BOM, or at line ends left over from the previous record.
fn record_start(content: &str, byte: usize) -> usize {
    let mut start = if byte == 0 && content.starts_with('\u{feff}') { 3 } else { byte };
    while matches!(content.as_bytes().get(start), Some(b'\r' | b'\n')) {
        start += 1;
    }
    start
}

/// A CSV field is quoted when its first raw byte is `"`.
fn is_quoted(content: &str, field_start: usize) -> bool {
    content.as_bytes().get(field_start) == Some(&b'"')
}

thread_local! {
    /// One reader, reset for each record: building one computes its transition tables, which took 7 % of the time to
    /// parse Odoo's addons, and a clone of a `csv_core::Reader` loses most of them.
    static RAW_READER: RefCell<csv_core::Reader> = RefCell::new(csv_core::Reader::new());
}

/// Returns (raw length of the first field of `input`, bytes consumed including the delimiter or line end).
fn read_raw_field(reader: &mut csv_core::Reader, input: &[u8]) -> (usize, usize) {
    // the decoded value is not needed, but an empty buffer never advances
    let mut output = [0u8; 256];
    let mut consumed = 0;
    loop {
        let (result, nin, _) = reader.read_field(&input[consumed..], &mut output);
        consumed += nin;
        if matches!(result, ReadFieldResult::Field { .. } | ReadFieldResult::End) {
            break;
        }
    }
    // the bytes read end with the `,` or line end that closed the field, except at end of file
    let len = match input[..consumed].last() {
        Some(b',' | b'\r' | b'\n') => consumed - 1,
        _ => consumed,
    };
    (len, consumed)
}

/// Each field of `record` with its raw byte range in `content`, quotes and `""` escapes included.
pub struct CsvFieldIter<'a> {
    fields: std::iter::Zip<csv::StringRecordIter<'a>, std::vec::IntoIter<TextRange>>,
}

impl<'a> CsvFieldIter<'a> {
    pub fn new(record: &'a StringRecord, content: &str) -> Option<Self> {
        let mut start = record_start(content, record.position()?.byte() as usize);
        let ranges: Vec<TextRange> = RAW_READER.with_borrow_mut(|reader| {
            reader.reset();
            record.iter().map(|_| {
                let (len, consumed) = read_raw_field(reader, &content.as_bytes()[start..]);
                let range = range_to_text_range(start..start + len);
                start += consumed;
                range
            }).collect()
        });
        Some(Self { fields: record.iter().zip(ranges) })
    }
}

impl<'a> Iterator for CsvFieldIter<'a> {
    type Item = (TextRange, &'a str);

    fn next(&mut self) -> Option<Self::Item> {
        let (field, range) = self.fields.next()?;
        Some((range, field))
    }
}

/// The offset in `content` of each byte of the value of the cell at `cell_start`, and of its end: the quotes of the cell
/// are not of it, `""` is one quote, what follows the closing quote is. `None` when the cell does not read as `value`.
fn csv_value_offsets(value: &str, content: &str, cell_start: usize) -> Option<Vec<usize>> {
    let mut quoted = is_quoted(content, cell_start);
    let mut index = cell_start + usize::from(quoted);
    let mut offsets = Vec::with_capacity(value.len() + 1);
    let bytes = content.as_bytes();
    for &byte in value.as_bytes() {
        if quoted && bytes.get(index) == Some(&b'"') {
            index += 1;
            // the closing quote: the rest of the cell is as it is
            quoted = bytes.get(index) == Some(&b'"');
        }
        if bytes.get(index) != Some(&byte) {
            return None;
        }
        offsets.push(index);
        index += 1;
    }
    offsets.push(index);
    Some(offsets)
}

/// Each non-empty xml id of a comma separated `/id` cell, with its byte range in `content`.
pub fn split_csv_xml_ids<'a>(field: &'a str, content: &str, cell_start: TextSize) -> impl Iterator<Item = (&'a str, TextRange)> {
    let offsets = csv_value_offsets(field, content, cell_start.to_usize());
    let mut offset = 0;
    field.split(',').filter_map(move |segment| {
        let start = offset + segment.len() - segment.trim_start().len();
        offset += segment.len() + 1;
        let xml_id = segment.trim();
        if xml_id.is_empty() {
            return None;
        }
        let offsets = offsets.as_ref()?;
        // up to the end of its last character, not to the start of what follows (a quote may stand between)
        Some((xml_id, range_to_text_range(offsets[start]..offsets[start + xml_id.len() - 1] + 1)))
    })
}

pub struct CsvRecordIter<'a> {
    content: &'a str,
    records: csv::StringRecordsIter<'a, &'a [u8]>,
    first_record: Option<Result<StringRecord, csv::Error>>,
    // We keep a window of two records, because errors only have position
    // not range. So to give a range for an error we need to know where the next record starts.
    // If the error is on the last record, we give a range until the end of the file.
    second_record: Option<Result<StringRecord, csv::Error>>,
}

impl<'a> CsvRecordIter<'a> {
    pub fn new(renderer: &'a mut csv::Reader<&'a [u8]>, content: &'a str) -> Self {
        let mut records = renderer.records();
        let first_record = records.next();
        let second_record = records.next();
        Self { records, content, first_record, second_record }
    }
}

impl<'a> Iterator for CsvRecordIter<'a> {
    // (range, record or error)
    // TextRange are byte offsets in the file, used for diagnostics range
    type Item = (TextRange, Result<StringRecord, csv::Error>);

    fn next(&mut self) -> Option<Self::Item> {
        let record = self.first_record.take()?;
        let position = match record {
            Ok(ref rec) => rec.position()?.byte(),
            Err(ref err) => err.position()?.byte(),
        };
        let start = record_start(self.content, position as usize) as u32;
        let end = match self.second_record {
            Some(Ok(ref rec)) => rec.position()?.byte() as u32,
            Some(Err(ref err)) => err.position()?.byte() as u32,
            None => self.content.len() as u32,
        };
        self.first_record = self.second_record.take();
        self.second_record = self.records.next();
        let range = range_to_text_range(start..end);
        Some((range, record))
    }
}

/// What a record of `ir.access` (Odoo 20) names: the model of its `model_id`, a field of its `domain`.
pub struct AccessCell {
    pub range: std::ops::Range<usize>,
    model: OYarn,
    /// the mention of the domain, and the segment of it
    field: Option<(FieldMention, usize)>,
}

impl AccessCell {
    pub fn symbols(&self, session: &mut SessionInfo, module: Option<ModuleKey>) -> Vec<SymbolKey> {
        match &self.field {
            Some((mention, index)) => xml_expressions::resolve_mention(session, mention, *index, module),
            None => match session.model_mgr().get_model_key(&self.model) {
                Some(model) => session.model_mgr()[model].get_model_symbols(session.st(), None).map(SymbolKey::from).collect(),
                None => vec![],
            },
        }
    }
}

/// The models and the fields that `cells`, those of a record of `ir.access`, name.
pub fn access_cell(session: &SessionInfo, headers: &[OYarn], cells: CsvFieldIter, content: &str) -> Vec<AccessCell> {
    let cells: Vec<(TextRange, &str)> = cells.collect();
    let cell = |name: &str| headers.iter().position(|header| header == name).and_then(|index| cells.get(index).copied());
    let mut found = vec![];
    // by the name of the model, or by its XML id
    let model = match (cell("model_id"), cell("model_id/id").or_else(|| cell("model_id:id"))) {
        (Some((range, name)), _) => {
            let trimmed = name.trim();
            let Some(offsets) = csv_value_offsets(name, content, range.start().to_usize()) else { return found };
            let start = name.len() - name.trim_start().len();
            let model = oyarn!("{}", trimmed);
            if let Some(&at) = offsets.get(start).filter(|_| !trimmed.is_empty()) {
                found.push(AccessCell { range: at..at + trimmed.len(), model: model.clone(), field: None });
            }
            Some(model)
        },
        (None, Some((_, id))) => session.model_mgr().model_of_xml_id(id.trim()),
        (None, None) => None,
    };
    let Some(model) = model else { return found };
    if let Some((range, domain)) = cell("domain") && !domain.trim().is_empty()
        && let Some(offsets) = csv_value_offsets(domain, content, range.start().to_usize()) {
            for mention in xml_expressions::domain_mentions(domain, &offsets, &model, None) {
                for index in 0..mention.segments.len() {
                    let (name, range) = mention.segments[index].clone();
                    let range = range.start..range.start + name.len();
                    found.push(AccessCell { range, model: model.clone(), field: Some((mention.clone(), index)) });
                }
            }
        }
    found
}

pub struct CsvAstUtils {}

impl CsvAstUtils {

    /// Whether the records of the file are the accesses of Odoo 20.
    pub fn is_access(path: &str) -> bool {
        path.rsplit('/').next().is_some_and(|name| name == "ir.access.csv")
    }

    pub fn get_symbols(
        session: &mut SessionInfo,
        file_symbol: CsvFileKey,
        csv_reader: &mut Reader<&[u8]>,
        model_name: &OYarn,
        offset: usize,
        content: &str,
    ) -> Vec<GotoSource> {
        let mut results = vec![];
        let module = session.st().find_module(file_symbol);
        let Some(model) = session.model_mgr().get_model_key(model_name) else {return vec![];};
        let Some(main_symbol) = session.model_mgr()[model].get_main_symbols(session, module).next() else {
            return results;
        };
        let mut headers = vec![];
        if !csv_reader.has_headers() {
            return results;
        }
        let file_info = session.file_mgr().get_file_info(session.st().file_path(file_symbol.into())).unwrap();
        let Ok(header) = csv_reader.headers() else { return results;};
        for (range, h) in CsvFieldIter::new(header, content).unwrap() {
            headers.push(oyarn!("{}", h));
            let (h_start, end) = (range.start().to_usize(), range.end().to_usize());
            if offset >= h_start && offset <= end {
                let mut start = h_start + usize::from(is_quoted(content, h_start));
                // each field of the path, on the model of the one before
                let mut walker = DeepFieldEvalWalker::new(main_symbol.into(), module);
                for segment in h.split([':', '/']) {
                    let Some(base) = walker.get_model_symbol(session) else { break };
                    let symbols = walker.get_model_fields(session, base, segment);
                    let segment_end = start + segment.len();
                    if offset <= segment_end {
                        let position = |offset: usize| session.file_mgr()[file_info].offset_to_position(offset as u32, session.sync_odoo.encoding);
                        // the quote before the first one, the separator or the quote after it
                        let is_first = start == h_start + usize::from(is_quoted(content, h_start));
                        let is_last = h_start + h.len() <= segment_end;
                        let origin_selection_range = Some(Range {
                            start: position(if is_first { h_start } else { start }),
                            end: position(if is_last { end } else { segment_end + 1 }),
                        });
                        results.extend(symbols.into_iter().map(|symbol| GotoSource { source: GotoSourceType::SymbolKey(symbol), origin_selection_range }));
                        break;
                    }
                    start = segment_end + 1;
                }
            }
        }
        if headers.contains(&oyarn!("id")) {
            for record in csv_reader.records().filter_map(Result::ok) {
                CsvAstUtils::get_symbols_in_record(
                    session,
                    offset,
                    &headers,
                    &record,
                    &mut results,
                    file_symbol,
                    main_symbol.into(),
                    module,
                    content,
                    file_info,
                );
            }
        }
        results
    }

    fn get_symbols_in_record(
        session: &mut SessionInfo,
        offset: usize,
        headers: &[OYarn],
        record: &StringRecord,
        results: &mut Vec<GotoSource>,
        csv_symbol: CsvFileKey,
        main_symbol: SymbolKey,
        module: Option<ModuleKey>,
        content: &str,
        file_info: FileInfoKey,
    ) {
        let Some(field_iter) = CsvFieldIter::new(record, content) else { return; };
        let cursor = TextSize::new(offset as u32);
        //Search for selected field
        let Some((idx, (field_range, field))) = field_iter
            .enumerate()
            .find(|(_, (range, _))| range.contains_inclusive(cursor))
        else { return; };
        let field_data = oyarn!("{}", field);
        if headers.len() <= idx {
            return;
        }
        let field_elts = headers.get(idx).unwrap().splitn(2, [':', '/']).collect::<Vec<_>>();
        let field_name = field_elts[0];
        let relational_field = field_elts.get(1);
        // the model and the fields of the domain of an access
        if CsvAstUtils::is_access(session.st().path(csv_symbol.into())) {
            let Some(cells) = CsvFieldIter::new(record, content) else { return };
            let found = access_cell(session, headers, cells, content).into_iter().find(|cell| cell.range.start <= offset && offset <= cell.range.end);
            if let Some(cell) = found {
                let position = |offset: usize| session.file_mgr()[file_info].offset_to_position(offset as u32, session.sync_odoo.encoding);
                let origin_selection_range = Some(Range { start: position(cell.range.start), end: position(cell.range.end) });
                let symbols = cell.symbols(session, module);
                results.extend(symbols.into_iter().map(|symbol| GotoSource { source: GotoSourceType::SymbolKey(symbol), origin_selection_range }));
                return;
            }
        }
        //if the selected field is "id", return the xml_id record with the same id from the same csv file
        if field_name == "id" {
            for data in session.st()[csv_symbol].data_symbols().iter() {
                if let Some(record_key) = data.as_xml_record_key() {
                    let record = &session.st()[record_key];
                    let Some(record_xml_id) = &record.xml_id else {continue;};
                    let is_id = field_data == *record_xml_id || field_data.rsplit('.').next() == Some(record_xml_id.as_str());
                    if record.range.contains_range(field_range) && is_id
                        && let Some(xml_id) = record.fields().get(XmlFieldName::Id.as_str())
                    {
                        results.push(GotoSource {
                            source: GotoSourceType::SymbolKey((*xml_id).into()),
                            origin_selection_range: None,
                        });
                        break;
                    }
                }
            }
        //in case of relational field, return the field in the related model
        } else if let Some(&relational_field) = relational_field
        && relational_field == XmlFieldName::Id.as_str()  // Only id because we will only look for xml_ids
        {
            // 1. find relational field in current model
            let mut deep_field_walker = DeepFieldEvalWalker::new(main_symbol, module);
            let _ = deep_field_walker.get_model_fields(session, main_symbol, field_name);
            let Some(_) = deep_field_walker.get_model_symbol(session) else {
                return;
            };
            let Some((xml_id, id_range)) = split_csv_xml_ids(field, content, field_range.start())
                .find(|(_, range)| range.contains_inclusive(cursor))
            else {
                return;
            };
            let id_range = session.file_mgr()[file_info].text_range_to_range(id_range, session.sync_odoo.encoding);
            // We found the relational model referred to, we can lookup the xml_id now
            results.extend(
                SyncOdoo::get_xml_ids(
                    session,
                    csv_symbol.into(),
                    xml_id,
                    TextRange::default(), //we don't care about range as it's used only for diagnostic
                    &mut vec![],
                )
                .iter_valid(session.st())
                .map(|xml_id| GotoSource {
                    source: GotoSourceType::SymbolKey(xml_id.into()),
                    origin_selection_range: Some(id_range),
                }),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CsvFieldIter, CsvRecordIter, split_csv_xml_ids};

    fn raw_fields(content: &str) -> Vec<Vec<&str>> {
        let mut reader = csv::ReaderBuilder::new().has_headers(false).flexible(true).from_reader(content.as_bytes());
        reader.records().map(|record| {
            let record = record.unwrap();
            CsvFieldIter::new(&record, content).unwrap().map(|(range, _)| &content[range]).collect()
        }).collect()
    }

    #[test]
    fn double_quote_escapes() {
        assert_eq!(raw_fields("\"a \"\"b\"\" ç\",x\n"), [["\"a \"\"b\"\" ç\"", "x"]]);
    }

    #[test]
    fn text_after_closing_quote() {
        assert_eq!(raw_fields("\"ab\"cd,x"), [["\"ab\"cd", "x"]]);
    }

    #[test]
    fn newline_in_quoted_field() {
        assert_eq!(raw_fields("\"a\nb\",x\ny,z\n"), [["\"a\nb\"", "x"], ["y", "z"]]);
    }

    #[test]
    fn bom() {
        assert_eq!(raw_fields("\u{feff}id,name\nç,b\n"), [["id", "name"], ["ç", "b"]]);
        assert_eq!(raw_fields("\u{feff}\"id\",name\n"), [["\"id\"", "name"]]);
    }

    #[test]
    fn crlf_and_blank_lines() {
        assert_eq!(raw_fields("a,b\r\n\r\nc,\"d\"\r\n"), [["a", "b"], ["c", "\"d\""]]);
        assert_eq!(raw_fields("a,b\n\n\nc,d"), [["a", "b"], ["c", "d"]]);
        assert_eq!(raw_fields("a,b\rc,d\r"), [["a", "b"], ["c", "d"]]);
    }

    #[test]
    fn empty_fields() {
        assert_eq!(raw_fields("a,,\n,b\n"), [vec!["a", "", ""], vec!["", "b"]]);
    }

    #[test]
    fn field_longer_than_output_buffer() {
        let long = format!("\"{}\"", "é".repeat(300));
        let content = format!("{long},y\n");
        assert_eq!(raw_fields(&content), [[long.as_str(), "y"]]);
    }

    #[test]
    fn xml_ids_of_a_cell() {
        let ids = |cell: &'static str| -> Vec<(String, String)> {
            let mut reader = csv::ReaderBuilder::new().has_headers(false).from_reader(cell.as_bytes());
            let record = reader.records().next().unwrap().unwrap();
            let (range, field) = CsvFieldIter::new(&record, cell).unwrap().next().unwrap();
            split_csv_xml_ids(field, cell, range.start()).map(|(id, range)| (id.to_string(), cell[range].to_string())).collect()
        };
        let pairs = |ids: &[(&str, &str)]| ids.iter().map(|(id, text)| (id.to_string(), text.to_string())).collect::<Vec<_>>();
        assert_eq!(ids("a,x"), pairs(&[("a", "a")]));
        assert_eq!(ids("\" a, m.b,,é \",x"), pairs(&[("a", "a"), ("m.b", "m.b"), ("é", "é")]));
        assert_eq!(ids("\"a1\"é,x"), pairs(&[("a1é", "a1\"é")]));
        assert_eq!(ids("\"a1\"\",é\""), pairs(&[("a1\"", "a1\"\""), ("é", "é")]));
    }

    #[test]
    fn record_ranges_skip_bom_and_line_ends() {
        let content = "\u{feff}a,b\r\n\r\nc,d\r\n";
        let mut reader = csv::ReaderBuilder::new().has_headers(false).from_reader(content.as_bytes());
        let starts: Vec<u32> = CsvRecordIter::new(&mut reader, content).map(|(range, _)| range.start().into()).collect();
        assert_eq!(starts, [3, 10]);
    }
}
