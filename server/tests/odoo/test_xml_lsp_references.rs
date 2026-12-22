//! References, highlights and renames of `module_xml_lsp` that need cases of their own.

use lsp_types::{DocumentHighlightParams, PartialResultParams, Position, TextDocumentPositionParams, WorkDoneProgressParams};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::features::document_highlight::DocumentHighlightFeature;
use odoo_ls_server::features::rename::RenameFeature;
use odoo_ls_server::threads::SessionInfo;

use crate::test_xml_lsp::{assert_not_renamed, module_file, position_of, references, renamed_lines, spots};

/// The position, in UTF-16 units, of the `nth` occurrence (0-based) of `needle` in `content`, plus `delta` units.
pub(crate) fn utf16_position(content: &str, needle: &str, nth: usize, delta: u32) -> Position {
    let start = content.match_indices(needle).nth(nth).unwrap_or_else(|| panic!("{needle:?} #{nth} not found")).0;
    let line = content[..start].matches('\n').count() as u32;
    let before = &content[content[..start].rfind('\n').map_or(0, |i| i + 1)..start];
    Position::new(line, before.encode_utf16().count() as u32 + delta)
}

/// `(line, character)` of the highlights of the file at `position`, sorted.
pub(crate) fn highlights(session: &mut SessionInfo, path: &str, position: Position) -> Vec<(u32, u32)> {
    let params = DocumentHighlightParams {
        text_document_position_params: TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    };
    let found = DocumentHighlightFeature::get(session, params).unwrap_or_default();
    let mut found: Vec<_> = found.iter().map(|h| (h.range.start.line, h.range.start.character)).collect();
    found.sort();
    found
}

/// A field whose name starts with a letter outside of ASCII is searched in strings as any other.
pub fn test_references_of_non_ascii_names(mut session: SessionInfo) {
    let path = module_file("models/search_cases.py");
    let content = std::fs::read_to_string(&path).unwrap();
    let expected: Vec<(u32, u32)> = [("    état = fields", 4), ("depends(\"état", 9), ("record.état", 7)]
        .iter()
        .map(|&(needle, delta)| utf16_position(&content, needle, 0, delta))
        .map(|position| (position.line, position.character))
        .collect();
    let declaration = utf16_position(&content, "    état = fields", 0, 4);
    for position in [declaration, utf16_position(&content, "depends(\"état", 0, 10), utf16_position(&content, "record.état", 0, 7)] {
        let found: Vec<(u32, u32)> = spots(&references(&mut session, &path, position)).iter().map(|(_, line, character)| (*line, *character)).collect();
        assert_eq!(found, expected, "references at {position:?}");
        assert_eq!(highlights(&mut session, &path, position), expected, "highlights at {position:?}");
    }
}

/// An alias with letters outside of ASCII leads to the files that import it from the file that gives it.
pub fn test_references_of_an_alias_outside_of_ascii(mut session: SessionInfo) {
    let (path, content) = search_cases();
    let found = spots(&references(&mut session, &path, utf16_position(&content, "as appelé", 0, 4)));
    let uses = std::fs::read_to_string(module_file("models/search_uses.py")).unwrap();
    let position = utf16_position(&uses, "import appelé", 0, 7);
    let expected = ("search_uses.py".to_string(), position.line, position.character);
    assert!(found.contains(&expected), "{expected:?} in {found:?}");
}

fn search_cases() -> (String, String) {
    let path = module_file("models/search_cases.py");
    let content = std::fs::read_to_string(&path).unwrap();
    (path, content)
}

/// The rename at `position` makes no edit. Its preparation, which searches nothing, may accept the position.
fn assert_rename_refused(session: &mut SessionInfo, path: &str, position: Position, what: &str) {
    let params = lsp_types::RenameParams {
        text_document_position: TextDocumentPositionParams {
            text_document: lsp_types::TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) },
            position,
        },
        new_name: "zzz".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    };
    let edit = RenameFeature::rename(session, params);
    assert!(edit.is_none(), "rename of {what}: {edit:?}");
}

/// The keyword argument of `functools.partial(obj.method, name=1)` is renamed with the parameter of the method.
pub fn test_rename_through_partial(mut session: SessionInfo) {
    let (path, _) = search_cases();
    let expected = [
        "search_cases.py: def flagged(self, mark=0):",
        "search_cases.py: return mark",
        "search_cases.py: return functools.partial(self.flagged, mark=1)",
    ];
    for (needle, delta) in [("flag=0", 0), ("flagged, flag=1", 9)] {
        assert_eq!(renamed_lines(&mut session, &path, needle, delta, "mark"), expected, "rename from {needle}");
    }
}

/// A call that may reach the renamed parameter and another parameter of the name: neither renaming its keyword nor
/// keeping it is right, nothing is renamed.
pub fn test_rename_of_arguments_of_two_callees(mut session: SessionInfo) {
    let (path, content) = search_cases();
    // two unrelated methods, two unrelated dataclasses
    for (needle, delta) in [("def feed(self, amount", 15), ("    width: int", 4)] {
        assert_rename_refused(&mut session, &path, position_of(&content, needle, 0, delta), needle);
    }
    for (needle, delta) in [("pet.feed(amount", 9), ("box(width", 4)] {
        assert_not_renamed(&mut session, &path, position_of(&content, needle, 0, delta), needle);
    }
    // what lacks the parameter cannot take the argument
    assert_eq!(renamed_lines(&mut session, &path, "def hoot(self, volume", 15, "loud"), [
        "search_cases.py: def hoot(self, loud=1):",
        "search_cases.py: return loud",
        "search_cases.py: quiet.hoot(loud=2)",
    ]);
    // an override takes the same parameter
    assert_eq!(renamed_lines(&mut session, &path, "bird.fly(speed", 9, "pace"), [
        "search_cases.py: def fly(self, pace=1):",
        "search_cases.py: return pace",
        "search_cases.py: def fly(self, pace=2):",
        "search_cases.py: return pace",
        "search_cases.py: bird.fly(pace=3)",
    ]);
    // the signatures of an overloaded method are one method
    assert_eq!(renamed_lines(&mut session, &path, "blow(times=2)", 5, "count"), [
        "search_cases.py: def blow(self, count: int) -> int: ...",
        "search_cases.py: def blow(self, count: str) -> str: ...",
        "search_cases.py: def blow(self, count=1):",
        "search_cases.py: return count",
        "search_cases.py: SearchHorn().blow(count=2)",
    ]);
}

/// A model that a CSV file of a module is named after is not renamed: the file would go on loading into the old name.
pub fn test_rename_of_models_with_csv_files(mut session: SessionInfo) {
    let (path, content) = search_cases();
    // of the demo data, of the data
    for needle in ["_name = \"xml_lsp.search.demo", "_name = \"xml_lsp.search.marked"] {
        assert_not_renamed(&mut session, &path, position_of(&content, needle, 0, 12), needle);
    }
    // a model without such a file is renamed
    assert_eq!(renamed_lines(&mut session, &path, "_name = \"xml_lsp.search.unicode", 12, "xml_lsp.search.other"), [
        "search_cases.py: _name = \"xml_lsp.search.other\"",
    ]);
}

/// The headers of a CSV file name the field also when the search starts on another declaration of the member.
pub fn test_rename_from_another_declaration_of_a_field(mut session: SessionInfo) {
    let (path, _) = search_cases();
    for needle in ["    def search_mark", "    search_mark = fields"] {
        let delta = needle.find("search_mark").unwrap() as u32;
        let mut found = renamed_lines(&mut session, &path, needle, delta, "found_mark");
        found.sort();
        assert_eq!(found, [
            "search_cases.py: def found_mark(self):",
            "search_cases.py: found_mark = fields.Char()",
            "xml_lsp.search.marked.csv: id,found_mark",
        ], "rename from {needle}");
    }
}

/// A field of a dataclass that the body of the class assigns again is named by the calls of the class.
pub fn test_rename_of_a_dataclass_field_assigned_again(mut session: SessionInfo) {
    let (path, _) = search_cases();
    for needle in ["    along = 1", "    along: int"] {
        assert_eq!(renamed_lines(&mut session, &path, needle, 4, "reach"), [
            "search_cases.py: reach: int = 0",
            "search_cases.py: reach = 1",
            "search_cases.py: return SearchPoint(reach=2)",
        ], "rename from {needle}");
    }
}

/// An alias of a class body is known by the syntax, whatever the lines of the import.
pub fn test_rename_of_an_alias_of_a_class_body(mut session: SessionInfo) {
    let (path, _) = search_cases();
    assert_eq!(renamed_lines(&mut session, &path, "as search_cal", 3, "new_cal"), [
        "search_cases.py: alias_func as new_cal,",
        "search_cases.py: new_cal = staticmethod(new_cal)",
        "search_cases.py: return self.new_cal(1), SearchRebound.new_cal(2)",
    ]);
}

/// So is the name of a `def` or a `class`: a comment that ends as a definition starts makes none.
pub fn test_rename_after_a_comment(mut session: SessionInfo) {
    let (path, _) = search_cases();
    assert_eq!(renamed_lines(&mut session, &path, "search_total += 1", 0, "found_total"), [
        "search_cases.py: found_total = 0",
        "search_cases.py: found_total += 1",
    ]);
}

/// A highlight in a CSV file marks the uses of the file: its headers that name a field, its cells that name an XML id.
pub fn test_highlights_of_csv_files(mut session: SessionInfo) {
    let path = module_file("data/xml_lsp.ref.sale.csv");
    let content = std::fs::read_to_string(&path).unwrap();
    let spots = |needles: &[(&str, u32)]| -> Vec<(u32, u32)> {
        needles.iter().map(|&(needle, delta)| {
            let position = utf16_position(&content, needle, 0, delta);
            (position.line, position.character)
        }).collect()
    };
    let cells = spots(&[("a,record_mark", 2), ("module_xml_lsp.record_mark", 0)]);
    assert_eq!(highlights(&mut session, &path, utf16_position(&content, "a,record_mark", 0, 4)), cells);
    let headers = spots(&[("id,order_mark", 3), ("parent_id/order_mark", 10)]);
    assert_eq!(highlights(&mut session, &path, utf16_position(&content, "id,order_mark", 0, 5)), headers);
}
