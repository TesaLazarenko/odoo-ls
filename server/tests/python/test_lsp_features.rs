use std::env;
use std::path::Path;

use lsp_types::request::GotoImplementationParams;
use lsp_types::{
    DocumentHighlightParams, GotoDefinitionResponse, FoldingRangeKind, FoldingRangeParams, PartialResultParams, Position, SignatureHelpParams,
    TextDocumentIdentifier, TextDocumentPositionParams, WorkDoneProgressParams,
};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::features::document_highlight::DocumentHighlightFeature;
use odoo_ls_server::features::folding_range::FoldingRangeFeature;
use odoo_ls_server::features::hierarchy::HierarchyFeature;
use odoo_ls_server::features::signature_help::SignatureHelpFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

fn fixture(session: &mut SessionInfo) -> (String, String) {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/lsp_features.py").sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let _ = odoo_ls_server::core::odoo::SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path));
    let content = std::fs::read_to_string(&path).unwrap();
    (path, content)
}

fn position(content: &str, needle: &str, delta: u32) -> Position {
    let line = content.lines().position(|l| l.contains(needle)).unwrap();
    let character = content.lines().nth(line).unwrap().find(needle).unwrap() as u32 + delta;
    Position { line: line as u32, character }
}

fn document_position(path: &str, position: Position) -> TextDocumentPositionParams {
    TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(path) }, position }
}

pub fn test_signature_help(mut session: SessionInfo) {
    let (path, content) = fixture(&mut session);
    let mut help = |position: Position| {
        SignatureHelpFeature::get(&mut session, SignatureHelpParams {
            context: None,
            text_document_position_params: document_position(&path, position),
            work_done_progress_params: WorkDoneProgressParams::default(),
        }).expect("a signature")
    };
    // `greet("a", 2|)`: the second parameter
    let at_second = help(position(&content, "greet(\"a\", 2)", 12));
    assert_eq!(at_second.signatures[0].label, "greet(name: str, times=…, *rest, loud: bool=…, **extra)");
    assert_eq!(at_second.active_parameter, Some(1));
    assert_eq!(at_second.signatures[0].documentation, Some(lsp_types::Documentation::String("Greets.".to_string())));
    // a method called on an instance: without `self`
    let method = help(position(&content, "hello(\"b\", \"?\")", 12));
    assert_eq!(method.signatures[0].label, "hello(who, punctuation=…)");
    assert_eq!(method.active_parameter, Some(1));
    // a keyword argument: its parameter
    let keyword = help(position(&content, "times=3", 7));
    assert_eq!(keyword.active_parameter, Some(1));
}

pub fn test_document_highlight(mut session: SessionInfo) {
    let (path, content) = fixture(&mut session);
    let highlights = DocumentHighlightFeature::get(&mut session, DocumentHighlightParams {
        text_document_position_params: document_position(&path, position(&content, "message = name * times", 1)),
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    }).expect("highlights");
    let mut lines: Vec<u32> = highlights.iter().map(|h| h.range.start.line).collect();
    lines.sort();
    assert_eq!(lines, [6, 8, 8, 9], "the occurrences of `message` in greet: {highlights:?}");
}

pub fn test_folding_ranges(mut session: SessionInfo) {
    let (path, _) = fixture(&mut session);
    let ranges = FoldingRangeFeature::get(&mut session, FoldingRangeParams {
        text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&path) },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    }).expect("folding ranges");
    let has = |start: u32, end: u32, kind: FoldingRangeKind| ranges.iter().any(|r| r.start_line == start && r.end_line == end && r.kind == Some(kind.clone()));
    assert!(has(0, 1, FoldingRangeKind::Imports), "imports: {ranges:?}");
    assert!(has(4, 9, FoldingRangeKind::Region), "def greet: {ranges:?}");
    assert!(has(7, 8, FoldingRangeKind::Region), "if loud: {ranges:?}");
    assert!(has(12, 14, FoldingRangeKind::Region), "class Greeter: {ranges:?}");
    assert!(has(19, 22, FoldingRangeKind::Region), "multi-line call: {ranges:?}");
}

pub fn test_rename(mut session: SessionInfo) {
    let (path, content) = fixture(&mut session);
    let at_def = document_position(&path, position(&content, "def greet", 5));
    let prepared = odoo_ls_server::features::rename::RenameFeature::prepare(&mut session, at_def.clone());
    assert!(matches!(prepared, Some(lsp_types::PrepareRenameResponse::RangeWithPlaceholder { ref placeholder, .. }) if placeholder == "greet"), "{prepared:?}");
    let edit = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
        text_document_position: at_def,
        new_name: "salute".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).expect("an edit");
    let edits = edit.changes.unwrap().into_values().flatten().collect::<Vec<_>>();
    let mut lines: Vec<u32> = edits.iter().map(|e| e.range.start.line).collect();
    lines.sort();
    assert_eq!(lines, [4, 14, 17, 19], "{edits:?}");
    assert!(edits.iter().all(|e| e.new_text == "salute" && e.range.end.character - e.range.start.character == 5));
    // not a name of the workspace: a module of Python
    let at_import = document_position(&path, position(&content, "import os", 8));
    assert!(odoo_ls_server::features::rename::RenameFeature::prepare(&mut session, at_import).is_none());
    // not an identifier
    let invalid = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
        text_document_position: document_position(&path, position(&content, "def greet", 5)),
        new_name: "not valid".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    });
    assert!(invalid.is_none());
    // a request the client cancelled gives nothing, not a part of it
    let symbols = odoo_ls_server::core::odoo::SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).expect("the file");
    let at = position(&content, "def greet", 5);
    let references = |session: &mut SessionInfo| {
        let info = session.file_mgr().get_file_info(&path).unwrap();
        odoo_ls_server::features::references::ReferenceFeature::get_references(session, symbols, info, at.line, at.character)
    };
    let request = lsp_server::RequestId::from(7);
    session.sync_odoo.current_request_id = Some(request.clone());
    assert!(references(&mut session).is_none());
    let rename = |session: &mut SessionInfo| odoo_ls_server::features::rename::RenameFeature::rename(session, lsp_types::RenameParams {
        text_document_position: document_position(&path, position(&content, "def greet", 5)),
        new_name: "salute".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    });
    assert!(rename(&mut session).is_none());
    session.sync_odoo.running_request_ids.lock().unwrap().push(request);
    assert!(references(&mut session).is_some_and(|locations| locations.len() > 2));
    assert!(rename(&mut session).is_some());
    session.sync_odoo.current_request_id = None;
}

/// The lines of the edits of a rename, and the column of each.
fn renamed(session: &mut SessionInfo, path: &str, position: Position, new_name: &str) -> Vec<(u32, u32)> {
    let edit = odoo_ls_server::features::rename::RenameFeature::rename(session, lsp_types::RenameParams {
        text_document_position: document_position(path, position),
        new_name: new_name.to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).expect("an edit");
    let mut edits: Vec<(u32, u32)> = edit.changes.unwrap().into_values().flatten()
        .map(|e| (e.range.start.line, e.range.start.character)).collect();
    edits.sort();
    edits
}

/// The narrowing of an attribute (`isinstance(box.content, Dog)`) changes its type only: renames, references and
/// definition see the attribute and the name it is read from.
/// Go to implementation follows the subclasses of a class through others, each once; a rename reaches the calls and
/// patterns of those that inherit the member, not of those behind a class that defines its own.
pub fn test_subclasses(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/subclasses.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let _ = odoo_ls_server::core::odoo::SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path));
    let content = std::fs::read_to_string(&path).unwrap();
    let mut implementations = |needle: &str, delta: u32| -> Vec<u32> {
        let response = HierarchyFeature::implementation(&mut session, GotoImplementationParams {
            text_document_position_params: document_position(&path, position(&content, needle, delta)),
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
        });
        let Some(GotoDefinitionResponse::Array(locations)) = response else { panic!("implementations of {needle}") };
        let mut lines: Vec<u32> = locations.iter().map(|location| location.range.start.line + 1).collect();
        lines.sort();
        lines
    };
    // Square, Round, Rounded (reached twice), Tile, Custom, CustomTile
    assert_eq!(implementations("class Shape", 7), [11, 15, 20, 25, 29, 34]);
    // the definitions of `area` in Shape, Round and Rounded
    assert_eq!(implementations("def area", 5), [7, 16, 21]);
    // the keyword of `Tile(width=…)`, not those of the classes with an `__init__` of their own
    assert_eq!(renamed(&mut session, &path, position(&content, "def __init__(self, width", 19), "breadth"), [(3, 23), (4, 21), (42, 5), (46, 11)]);
    // the patterns of the subclasses, not of an unrelated class
    assert_eq!(renamed(&mut session, &path, position(&content, "size = 1", 0), "extent"), [(1, 4), (47, 14), (49, 16)]);
}

pub fn test_attribute_narrowing(mut session: SessionInfo) {
    use odoo_ls_server::core::odoo::SyncOdoo;
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/attribute_narrowing_lsp.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    // every use of `needle` from the line `from`, with the column of the part `at` characters after its start
    let uses = |needle: &str, at: usize, from: usize| -> Vec<(u32, u32)> {
        content.lines().enumerate().skip(from)
            .flat_map(|(line, text)| text.match_indices(needle).map(move |(column, _)| (line as u32, (column + at) as u32)).collect::<Vec<_>>())
            .collect()
    };
    // the parameter: its declaration and its uses, those where the attribute is narrowed too
    let mut expected = uses("box", 0, 18);
    expected.sort();
    assert_eq!(renamed(&mut session, &path, position(&content, "box: Box", 0), "crate_"), expected);
    // the attribute, from its definition and from a narrowed read
    let mut expected = uses(".content", 1, 8);
    expected.sort();
    assert_eq!(renamed(&mut session, &path, position(&content, "self.content = content", 5), "inside"), expected);
    assert_eq!(renamed(&mut session, &path, position(&content, "box.content.bark()", 4), "inside"), expected);
    assert_eq!(renamed(&mut session, &path, position(&content, "self.content.bark()", 5), "inside"), expected);
    // definition, hover
    for needle in ["box.content.bark()", "return box.content"] {
        let at = position(&content, needle, needle.find("content").unwrap() as u32 + 1);
        let locations = common::get_definition_locs(&mut session, file_symbol, file_info, at.line, at.character);
        assert_eq!(locations.iter().map(|l| l.target_range.start.line).collect::<Vec<_>>(), [9], "definition of {needle}");
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, at.line, at.character).unwrap();
        assert!(hover.contains("content: Dog") && !hover.contains("box.content"), "{hover}");
    }
    // the narrowing is no name
    let labels: Vec<String> = match odoo_ls_server::features::completion::CompletionFeature::autocomplete(&mut session, file_symbol, file_info, None, 28, 1) {
        Some(lsp_types::CompletionResponse::Array(items)) => items.into_iter().map(|i| i.label).collect(),
        Some(lsp_types::CompletionResponse::List(list)) => list.items.into_iter().map(|i| i.label).collect(),
        None => vec![],
    };
    assert!(labels.contains(&"lid".to_string()) && labels.iter().all(|label| !label.contains("lid.")), "{labels:?}");
}

/// `x += y` changes the type of `x` only: renames and definition see where it is declared, hover what it is there.
pub fn test_aug_assign(mut session: SessionInfo) {
    use odoo_ls_server::core::odoo::SyncOdoo;
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/aug_assign_lsp.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let uses = |needle: &str| -> Vec<(u32, u32)> {
        content.lines().enumerate()
            .flat_map(|(line, text)| text.match_indices(needle).map(move |(column, _)| (line as u32, column as u32)).collect::<Vec<_>>())
            .collect()
    };
    for (name, needles) in [
        ("total", ["total = Plus()", "total += Plus()", "total.two()", "total += total", "lambda: total"].as_slice()),
        ("many_ifs", ["many_ifs = Plus()", "return many_ifs"].as_slice()),
        ("VALUE", ["VALUE = Plus()", "VALUE += Plus()", "VALUE.two()", "return VALUE"].as_slice()),
    ] {
        for needle in needles {
            let at = position(&content, needle, needle.find(name).unwrap() as u32);
            assert_eq!(renamed(&mut session, &path, at, "renamed"), uses(name), "rename from {needle}");
            let locations = common::get_definition_locs(&mut session, file_symbol, file_info, at.line, at.character + 1);
            let declared = position(&content, &format!("{name} = Plus()"), 0).line;
            assert_eq!(locations.iter().map(|l| l.target_range.start.line).collect::<Vec<_>>(), [declared], "definition of {needle}");
        }
    }
    for (needle, shown) in [("total = Plus()", "total: Plus"), ("total.two()", "total: Other"), ("VALUE.two()", "VALUE: Other")] {
        let at = position(&content, needle, 1);
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, at.line, at.character).unwrap();
        assert!(hover.contains(shown), "hover of {needle}: {hover}");
    }
}

/// The names bound by targets of every form (a tuple of `with`, `*rest`, `**kw`, `as` and keyword patterns, the PEP 695
/// type parameters) have their definition, references and hover; a reference is the name, not the expression around it.
pub fn test_target_names(mut session: SessionInfo) {
    use odoo_ls_server::core::odoo::SyncOdoo;
    use odoo_ls_server::features::references::ReferenceFeature;
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/target_names_lsp.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    // the position of `name` in the first line that has `needle`
    let at = |needle: &str, name: &str| -> (u32, u32) {
        let p = position(&content, needle, needle.find(name).unwrap() as u32);
        (p.line, p.character)
    };
    // every name is checked before the test fails
    let mut failures = vec![];
    for (name, declared, uses) in [
        ("p1", "(p1, p2)", ["p1.one(1)"].as_slice()),
        ("p2", "(p1, p2)", ["p2.one(2)"].as_slice()),
        ("rest", "*rest]", ["or rest:", "            rest"].as_slice()),
        ("kw", "**kw}", ["va; kw"].as_slice()),
        ("aa", "x=aa)", ["aa; whole"].as_slice()),
        ("whole", "as whole", ["aa; whole"].as_slice()),
        ("T", "[T: A]", ["x: T", "list[T]", "-> T:"].as_slice()),
        ("U", "[U]", ["list[U]", "u: U", "-> U:", "kept: list[U]"].as_slice()),
        // PEP 695: the names of the class in the annotations of a method and in the bases of a class that have their
        // own type parameters; `type` aliases
        ("M", "Reg[M]", ["a: M", "tuple[M"].as_slice()),
        ("HKind", "HKind = int", ["k: HKind", "-> HKind"].as_slice()),
        ("OKind", "OKind = int", ["V, OKind]"].as_slice()),
        ("W", "Outer[W]", ["-> W"].as_slice()),
        ("Pair", "type Pair", ["p: Pair", "-> Pair"].as_slice()),
        ("Maker", "type Maker", ["m: Maker"].as_slice()),
        // the value of `type` sees the names of the whole scope and its own type parameters; strings of annotations and
        // bases are read as the names they hold
        ("Json", "type Json", ["str, Json]"].as_slice()),
        ("LaterName", "LaterName = A", ["list[LaterName]"].as_slice()),
        ("C", "Dec[C: A]", ["list[C]"].as_slice()),
        ("StrTarget", "StrTarget = A", ["\"StrTarget\", V"].as_slice()),
        ("Ts", "first[Ts]", ["'list[Ts]'", "-> 'Ts'"].as_slice()),
    ] {
        let declaration = at(declared, name);
        let mut expected: Vec<(u32, u32, u32)> = std::iter::once(declaration).chain(uses.iter().map(|needle| at(needle, name)))
            .map(|(line, column)| (line, column, column + name.len() as u32)).collect();
        expected.sort();
        for (line, column, _) in expected.clone() {
            let locations = common::get_definition_locs(&mut session, file_symbol, file_info, line, column);
            let found: Vec<(u32, u32)> = locations.iter().map(|l| (l.target_selection_range.start.line, l.target_selection_range.start.character)).collect();
            if found != [declaration] {
                failures.push(format!("definition of {name} at {line}:{column}: {found:?}"));
            }
            let references = ReferenceFeature::get_references(&mut session, file_symbol, file_info, line, column).unwrap_or_default();
            let mut found: Vec<(u32, u32, u32)> = references.iter().map(|l| (l.range.start.line, l.range.start.character, l.range.end.character)).collect();
            found.sort();
            if found != expected {
                failures.push(format!("references of {name} from {line}:{column}: {found:?}"));
            }
        }
    }
    // the second name of `a, b = tup()`, `tup() -> tuple[A, ...]`, is an `A`
    let (line, column) = at("b.one(3)", "b");
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line, column).unwrap();
    assert!(hover.contains("b: A"), "{hover}");
    // `r = a if c else z`: the reference of `z` is the name, not the ternary
    let (line, column) = at("else z", "z");
    let references = ReferenceFeature::get_references(&mut session, file_symbol, file_info, line, column).expect("references");
    let mut found: Vec<(u32, u32, u32)> = references.iter().map(|l| (l.range.start.line, l.range.start.character, l.range.end.character)).collect();
    found.sort();
    let declared = at("def targets(xs, c, z)", "z");
    assert_eq!(found, [(declared.0, declared.1, declared.1 + 1), (line, column, column + 1)]);
    // the values a name can have at a place, as Python gives them: what is bound before a `raise` does not leave a
    // loop through a `finally`, what a `continue` carries through it does; a lambda called in a loop sees what the
    // iteration before bound; the narrowings of a ternary assigned to the name it tests end with the assignment
    for (needle, name, has, has_not) in [
        ("return fb", "fb", ["A"].as_slice(), ["B"].as_slice()),
        ("return fc", "fc", ["A", "B", "None"].as_slice(), [].as_slice()),
        ("last.one(i)", "last", ["A"].as_slice(), [].as_slice()),
        ("return nx", "nx", ["D", "A"].as_slice(), ["B"].as_slice()),
        ("return na", "na", ["A"].as_slice(), ["B"].as_slice()),
        // loops one after the other, each with a `finally` that a `continue` goes through: read in linear time
        ("return sx, sy", "sx", ["A"].as_slice(), [].as_slice()),
    ] {
        let (line, column) = at(needle, name);
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line, column).unwrap();
        let prefix = format!("{name}: ");
        let value = hover.lines().find_map(|l| l.find(&prefix).map(|i| l[i + prefix.len()..].to_string())).unwrap_or_default();
        let names: Vec<&str> = value.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        if has.iter().any(|expected| !names.contains(expected)) || has_not.iter().any(|unexpected| names.contains(unexpected)) {
            failures.push(format!("{name} at {needle}: {hover}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A client that pulls the diagnostics: those of an open file are not pushed (an empty push
/// clears the ones pushed before it was opened), the request gives them with an id, the same id
/// gives an unchanged report, and closing a file of the workspace pushes them again (outside the
/// workspace, a closed file reports nothing).
pub fn test_pull_diagnostics(mut session: SessionInfo) {
    use lsp_server::Message;
    use lsp_types::notification::{Notification, PublishDiagnostics};
    use lsp_types::{
        DidCloseTextDocumentParams, DidOpenTextDocumentParams, DocumentDiagnosticParams, DocumentDiagnosticReport,
        DocumentDiagnosticReportResult, PublishDiagnosticsParams, TextDocumentItem,
    };
    use odoo_ls_server::core::odoo::Odoo;
    use odoo_ls_server::features::pull_diagnostics::PullDiagnosticsFeature;

    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/ols02001.py").sanitize();
    let uri = FileMgr::pathname2uri(&path);
    let pushed = |session: &mut SessionInfo| -> Vec<Vec<lsp_types::Diagnostic>> {
        let mut pushed = vec![];
        while let Some(message) = session._consume_message() {
            if let Message::Notification(n) = message && n.method == PublishDiagnostics::METHOD {
                let params: PublishDiagnosticsParams = serde_json::from_value(n.params).unwrap();
                if FileMgr::uri2pathname(params.uri.as_str()) == path {
                    pushed.push(params.diagnostics);
                }
            }
        }
        pushed
    };
    session.sync_odoo.pull_diagnostics = true;
    let folder = Path::new(&path).parent().unwrap().sanitize();
    session.file_mgr_mut().add_workspace_folder("diagnostics".to_string(), FileMgr::pathname2uri(&folder));
    let open = |session: &mut SessionInfo, version| Odoo::handle_did_open(session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: "python".to_string(), version, text: std::fs::read_to_string(&path).unwrap() },
    });
    open(&mut session, 1);
    odoo_ls_server::core::build_scheduler::BuildScheduler::process_rebuilds(&mut session, false);
    assert!(pushed(&mut session).iter().all(|d| d.is_empty()), "the diagnostics of an open file are pulled, not pushed");
    let pull = |session: &mut SessionInfo, previous_result_id: Option<String>| {
        PullDiagnosticsFeature::get(session, DocumentDiagnosticParams {
            text_document: TextDocumentIdentifier { uri: uri.clone() },
            identifier: None,
            previous_result_id,
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
        })
    };
    let Some(DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Full(full))) = pull(&mut session, None) else { panic!("a full report") };
    let codes: Vec<String> = full.full_document_diagnostic_report.items.iter()
        .filter_map(|d| match &d.code { Some(lsp_types::NumberOrString::String(c)) => Some(c.clone()), _ => None })
        .collect();
    assert!(!codes.is_empty() && codes.iter().all(|c| c == "OLS02001"), "{codes:?}");
    let id = full.full_document_diagnostic_report.result_id.clone();
    assert!(matches!(pull(&mut session, id), Some(DocumentDiagnosticReportResult::Report(DocumentDiagnosticReport::Unchanged(_)))));
    Odoo::handle_did_close(&mut session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri: uri.clone() } });
    let after_close = pushed(&mut session);
    assert_eq!(after_close.last().map(Vec::len), Some(codes.len()), "closed, the file has its diagnostics pushed again");
    // outside the workspace
    session.file_mgr_mut().remove_workspace_folder("diagnostics".to_string(), FileMgr::pathname2uri(&folder));
    open(&mut session, 2);
    odoo_ls_server::core::build_scheduler::BuildScheduler::process_rebuilds(&mut session, false);
    Odoo::handle_did_close(&mut session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri: uri.clone() } });
    assert!(pushed(&mut session).iter().all(|d| d.is_empty()), "a closed file outside the workspace reports nothing");
    session.sync_odoo.pull_diagnostics = false;
}

/// An empty list of diagnostics only clears: it is pushed once after diagnostics were shown, and
/// never for a file the client shows nothing for.
pub fn test_empty_diagnostics_are_pushed_once(mut session: SessionInfo) {
    use lsp_server::Message;
    use lsp_types::notification::{Notification, PublishDiagnostics};
    use lsp_types::{
        DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, PublishDiagnosticsParams,
        TextDocumentContentChangeEvent, TextDocumentItem, VersionedTextDocumentIdentifier,
    };
    use odoo_ls_server::core::odoo::Odoo;

    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/ols02001.py").sanitize();
    let uri = FileMgr::pathname2uri(&path);
    let pushed = |session: &mut SessionInfo| -> Vec<usize> {
        odoo_ls_server::core::build_scheduler::BuildScheduler::process_rebuilds(session, false);
        let mut pushed = vec![];
        while let Some(message) = session._consume_message() {
            if let Message::Notification(n) = message && n.method == PublishDiagnostics::METHOD {
                let params: PublishDiagnosticsParams = serde_json::from_value(n.params).unwrap();
                if FileMgr::uri2pathname(params.uri.as_str()) == path {
                    pushed.push(params.diagnostics.len());
                }
            }
        }
        pushed
    };
    let change = |session: &mut SessionInfo, version, text: &str| Odoo::handle_did_change(session, DidChangeTextDocumentParams {
        text_document: VersionedTextDocumentIdentifier { uri: uri.clone(), version },
        content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.to_string() }],
    });
    pushed(&mut session);
    Odoo::handle_did_open(&mut session, DidOpenTextDocumentParams {
        text_document: TextDocumentItem { uri: uri.clone(), language_id: "python".to_string(), version: 1, text: "import os\n".to_string() },
    });
    assert_eq!(pushed(&mut session), Vec::<usize>::new(), "nothing to show, nothing to clear");
    change(&mut session, 2, "import dscsqdcd\n");
    assert_eq!(pushed(&mut session).last(), Some(&1), "the diagnostic is pushed");
    change(&mut session, 3, "import os\n");
    assert_eq!(pushed(&mut session), vec![0], "fixed: cleared once");
    change(&mut session, 4, "import os\nimport sys\n");
    assert_eq!(pushed(&mut session), Vec::<usize>::new(), "still nothing to show");
    Odoo::handle_did_close(&mut session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri: uri.clone() } });
    pushed(&mut session);
}

/// Semantic tokens of a range are those of the full file in it; a delta from the last tokens
/// sent has no edit when nothing changed, and an unknown id gives the full tokens again.
pub fn test_semantic_tokens_range_and_delta(mut session: SessionInfo) {
    use lsp_types::{
        Range, SemanticTokensDeltaParams, SemanticTokensFullDeltaResult, SemanticTokensParams, SemanticTokensRangeParams,
        SemanticTokensRangeResult, SemanticTokensResult,
    };
    use odoo_ls_server::core::odoo::Odoo;
    use odoo_ls_server::features::semantic_tokens_delta::SemanticTokensDeltaFeature;

    let (path, _content) = fixture(&mut session);
    let uri = FileMgr::pathname2uri(&path);
    let document = TextDocumentIdentifier { uri: uri.clone() };
    let Ok(Some(SemanticTokensResult::Tokens(full))) = Odoo::handle_semantic_tokens(&mut session, SemanticTokensParams {
        text_document: document.clone(), work_done_progress_params: WorkDoneProgressParams::default(), partial_result_params: PartialResultParams::default(),
    }) else { panic!("full tokens") };
    assert!(full.data.len() > 4 && full.result_id.is_some());
    // absolute positions of the full tokens
    let mut absolute = vec![];
    let (mut line, mut start) = (0, 0);
    for token in &full.data {
        if token.delta_line > 0 { line += token.delta_line; start = token.delta_start } else { start += token.delta_start }
        absolute.push((line, start));
    }
    let (first_line, last_line) = (absolute[2].0, absolute[absolute.len() - 2].0);
    let expected = absolute.iter().filter(|(l, _)| *l >= first_line && *l < last_line).count();
    let Some(SemanticTokensRangeResult::Tokens(range)) = SemanticTokensDeltaFeature::range(&mut session, SemanticTokensRangeParams {
        text_document: document.clone(),
        range: Range { start: Position { line: first_line, character: 0 }, end: Position { line: last_line, character: 0 } },
        work_done_progress_params: WorkDoneProgressParams::default(), partial_result_params: PartialResultParams::default(),
    }) else { panic!("range tokens") };
    assert_eq!(range.data.len(), expected);
    assert_eq!(range.data[0].delta_line, first_line, "the range is encoded from the start of the file");
    let delta = |session: &mut SessionInfo, previous_result_id: String| SemanticTokensDeltaFeature::delta(session, SemanticTokensDeltaParams {
        text_document: document.clone(), previous_result_id,
        work_done_progress_params: WorkDoneProgressParams::default(), partial_result_params: PartialResultParams::default(),
    });
    let Some(SemanticTokensFullDeltaResult::TokensDelta(unchanged)) = delta(&mut session, full.result_id.clone().unwrap()) else { panic!("a delta") };
    assert!(unchanged.edits.is_empty() && unchanged.result_id.is_some() && unchanged.result_id != full.result_id);
    assert!(matches!(delta(&mut session, "unknown".to_string()), Some(SemanticTokensFullDeltaResult::Tokens(t)) if t.data == full.data));
}

/// Formatting by ruff (skipped where ruff is not installed): the whole file, or a range of it
/// only; a file that does not parse gives no edit.
pub fn test_formatting(mut session: SessionInfo) {
    use lsp_types::{DocumentFormattingParams, DocumentRangeFormattingParams, FormattingOptions, Range, TextEdit};
    use odoo_ls_server::features::formatting::FormattingFeature;

    if std::process::Command::new("ruff").arg("--version").output().is_err() {
        eprintln!("test_formatting skipped: ruff is not installed");
        return;
    }
    let directory = assert_fs::TempDir::new().unwrap();
    let path = directory.path().join("unformatted.py").sanitize();
    let text = "a=1\nb  =  [1,2]\n\n\n\n\nc=3\n";
    std::fs::write(&path, text).unwrap();
    let uri = FileMgr::pathname2uri(&path);
    let apply = |text: &str, edits: &[TextEdit]| {
        assert_eq!(edits.len(), 1);
        let lines: Vec<&str> = text.split_inclusive('\n').collect();
        let offset = |p: Position| lines[..(p.line as usize).min(lines.len())].concat().len() + p.character as usize;
        format!("{}{}{}", &text[..offset(edits[0].range.start)], edits[0].new_text, &text[offset(edits[0].range.end)..])
    };
    let options = FormattingOptions { tab_size: 4, insert_spaces: true, ..Default::default() };
    let edits = FormattingFeature::document(&mut session, DocumentFormattingParams {
        text_document: TextDocumentIdentifier { uri: uri.clone() }, options: options.clone(), work_done_progress_params: WorkDoneProgressParams::default(),
    }).expect("edits");
    assert_eq!(apply(text, &edits), "a = 1\nb = [1, 2]\n\n\nc = 3\n");
    // the second line only
    let edits = FormattingFeature::range(&mut session, DocumentRangeFormattingParams {
        text_document: TextDocumentIdentifier { uri: uri.clone() },
        range: Range { start: Position { line: 1, character: 0 }, end: Position { line: 1, character: 12 } },
        options: options.clone(), work_done_progress_params: WorkDoneProgressParams::default(),
    }).expect("edits");
    assert_eq!(apply(text, &edits), "a=1\nb = [1, 2]\n\n\n\n\nc=3\n");
    // a syntax error: no edit
    std::fs::write(&path, "def (:\n").unwrap();
    assert!(FormattingFeature::document(&mut session, DocumentFormattingParams {
        text_document: TextDocumentIdentifier { uri }, options, work_done_progress_params: WorkDoneProgressParams::default(),
    }).is_none());
}

/// Hover on a name whose values give the same type twice: each type is shown once, and each docstring is the one of
/// the value that gave the type, not the one of the next value.
pub fn test_hover_same_type_keeps_its_value(mut session: SessionInfo) {
    use odoo_ls_server::core::odoo::SyncOdoo;
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/hover_same_type.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    // two classes named Pet and a third class: the docstring of the third one is kept
    let at = position(&content, "return x", 7);
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, at.line, at.character).unwrap();
    assert!(hover.contains("Pet") && hover.contains("Other"), "{hover}");
    assert!(hover.contains("Doc A") && hover.contains("Doc C") && !hover.contains("Doc B"), "{hover}");
    // two functions of one signature: still the `def` form, with the docstring of the first one
    let at = position(&content, "return g", 7);
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, at.line, at.character).unwrap();
    assert!(hover.contains("def g(") && hover.contains("Doc of a"), "{hover}");
}
