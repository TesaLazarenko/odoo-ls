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
    assert_eq!(at_second.signatures[0].label, "greet(name: str, times=1, *rest, loud: bool=False, **extra)");
    assert_eq!(at_second.active_parameter, Some(1));
    assert_eq!(at_second.signatures[0].documentation, Some(lsp_types::Documentation::String("Greets.".to_string())));
    // a method called on an instance: without `self`
    let method = help(position(&content, "hello(\"b\", \"?\")", 12));
    assert_eq!(method.signatures[0].label, "hello(who, punctuation=\"!\")");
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
    assert!(!codes.is_empty() && codes.iter().all(|c| c == "OLS02001" || c == "OLS02003"), "{codes:?}");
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
        text_document: TextDocumentItem { uri: uri.clone(), language_id: "python".to_string(), version: 1, text: "import os\nos.sep\n".to_string() },
    });
    assert_eq!(pushed(&mut session), Vec::<usize>::new(), "nothing to show, nothing to clear");
    change(&mut session, 2, "import dscsqdcd  # noqa: F401\n");
    assert_eq!(pushed(&mut session).last(), Some(&1), "the diagnostic is pushed");
    change(&mut session, 3, "import os\nos.sep\n");
    assert_eq!(pushed(&mut session), vec![0], "fixed: cleared once");
    change(&mut session, 4, "import os\nimport sys\nos.sep, sys.path\n");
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
        eprintln!("Skipping test_formatting: ruff is not installed");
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

/// Hover, go to definition, Find References and rename see names inside annotation strings, including nested
/// quoted strings, implicit concatenation (same line and multiline), escapes, non-ASCII names, attributes and PEP 695
/// type parameters; `typing.cast` and its import/assignment aliases are annotation contexts, a user function named
/// `cast` is not; `Literal[...]` values and `Annotated[...]` metadata are not annotation expressions.
pub fn test_string_annotation_navigation_and_tokens(mut session: SessionInfo) {
    use lsp_types::{Range, SemanticTokensParams, SemanticTokensResult};
    use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
    use odoo_ls_server::features::references::ReferenceFeature;

    let path = env::current_dir().unwrap().join("tests/data/python/expressions/string_annotations_lsp.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, Path::new(&path)).unwrap();
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    let line_of = |marker: &str| lines.iter().position(|line| line.contains(marker)).unwrap_or_else(|| panic!("no line {marker}"));
    let position = |line: usize, byte: usize| -> Position {
        Position { line: line as u32, character: lines[line][..byte].encode_utf16().count() as u32 }
    };
    let at = |marker: &str, needle: &str, nth: usize| -> Position {
        let line = line_of(marker);
        let byte = lines[line].match_indices(needle).nth(nth).unwrap_or_else(|| panic!("no {needle} #{nth} in {marker}")).0;
        position(line, byte)
    };
    let range_on = |line: usize, byte: usize, len: usize| -> Range {
        Range { start: position(line, byte), end: position(line, byte + len) }
    };
    let range_of = |marker: &str, needle: &str, nth: usize| -> Range {
        let line = line_of(marker);
        let byte = lines[line].match_indices(needle).nth(nth).unwrap_or_else(|| panic!("no {needle} #{nth} in {marker}")).0;
        range_on(line, byte, needle.len())
    };
    let declaration = range_of("class Item:", "Item", 0);
    // Find References adds the declaration with the whole range of the symbol (`class Item` through its body). The
    // end of the declaration is the last non-blank line of its indented body, before the next non-indented statement.
    let full_declaration = |start_line: usize| -> Range {
        let mut end_line = start_line;
        let mut next = start_line + 1;
        while next < lines.len() {
            let line = lines[next];
            if line.trim().is_empty() {
                next += 1;
                continue;
            }
            if line.chars().next().is_some_and(char::is_whitespace) {
                end_line = next;
                next += 1;
                continue;
            }
            break;
        }
        Range { start: position(start_line, 0), end: position(end_line, lines[end_line].len()) }
    };
    let declaration_full = full_declaration(line_of("class Item:"));
    let inner = at("inner:", "Item", 0);
    let mut positives: Vec<(&str, Position, Range)> = vec![
        ("plain", at("plain:", "Item", 0), range_of("plain:", "Item", 0)),
        ("inner", inner, range_of("inner:", "Item", 0)),
        ("union", at("union:", "Item", 0), range_of("union:", "Item", 0)),
        ("nested", at("nested:", "Item", 0), range_of("nested:", "Item", 0)),
        ("nested_quoted", at("nested_quoted:", "Item", 0), range_of("nested_quoted:", "Item", 0)),
        ("escaped_quotes", at("escaped_quotes:", "Item", 0), range_of("escaped_quotes:", "Item", 0)),
        ("escaped_name", at("escaped_name:", "\\u0049tem", 0), range_of("escaped_name:", "\\u0049tem", 0)),
        (
            "named_escape",
            at("named_escape:", r"\N{LATIN CAPITAL LETTER I}tem", 0),
            range_of("named_escape:", r"\N{LATIN CAPITAL LETTER I}tem", 0),
        ),
        ("concat_list", at("concat_list:", "Item", 0), range_of("concat_list:", "Item", 0)),
        ("metadata annotation", at("metadata:", "Item", 0), range_of("metadata:", "Item", 0)),
        ("annotated_string annotation", at("annotated_string:", "Item", 0), range_of("annotated_string:", "Item", 0)),
        ("annotated_alias annotation", at("annotated_alias:", "Item", 0), range_of("annotated_alias:", "Item", 0)),
        ("generic_holder", at("generic_holder:", "Item", 0), range_of("generic_holder:", "Item", 0)),
        ("alias declaration target", at("AliasToItem = Item", "Item", 1), range_of("AliasToItem = Item", "Item", 1)),
    ];
    // same-line implicit concatenation: `"It" "em"` maps to the text between the outer quotes
    let concat_tokens = {
        let line = line_of("concat:");
        let text = lines[line];
        let quotes: Vec<usize> = text.match_indices('"').map(|(index, _)| index).collect();
        assert_eq!(quotes.len(), 4, "two string parts in `{text}`");
        let start = quotes[0] + 1;
        let end = quotes[3];
        let range = Range { start: position(line, start), end: position(line, end) };
        let cursor = position(line, quotes[2] + 1);
        positives.push(("concat", cursor, range));
        vec![
            range_on(line, quotes[0] + 1, quotes[1] - (quotes[0] + 1)),
            range_on(line, quotes[2] + 1, quotes[3] - (quotes[2] + 1)),
        ]
    };
    // multiline implicit concatenation with the name in one part
    {
        let line = line_of("concat_multiline:") + 2;
        let byte = lines[line].find("Item").unwrap();
        positives.push(("concat_multiline", position(line, byte), range_on(line, byte, 4)));
    }
    // multiline implicit concatenation splitting the name
    let (split_multiline, split_tokens, split_cursor) = {
        let first = line_of("concat_split_multiline:") + 1;
        let second = first + 1;
        let first_quote = lines[first].find('"').unwrap();
        let second_quotes: Vec<usize> = lines[second].match_indices('"').map(|(index, _)| index).collect();
        assert_eq!(second_quotes.len(), 2, "one string part on `{}`", lines[second]);
        let start = first_quote + 1;
        let end = second_quotes[1];
        let range = Range { start: position(first, start), end: position(second, end) };
        let tokens = vec![range_on(first, start, 2), range_on(second, second_quotes[0] + 1, 2)];
        let cursor = position(second, second_quotes[0] + 1);
        (range, tokens, cursor)
    };
    positives.push(("concat_split_multiline", split_cursor, split_multiline));
    // casts: typing.cast, typing_extensions.cast, aliased imports, module and assignment aliases
    for (name, marker) in [
        ("typing.cast", "a = typing.cast"),
        ("typing_extensions.cast", "b = typing_extensions.cast"),
        ("module alias cast", "c = te.cast"),
        ("assigned module alias cast", "d = mod_alias.cast"),
        ("imported cast", "e = cast"),
        ("aliased import cast", "f = alias_cast"),
        ("extensions aliased cast", "g = ext_alias"),
        ("assigned cast alias", "h = te_alias"),
        ("keyword cast", "i = cast"),
    ] {
        positives.push((name, at(marker, "Item", 0), range_of(marker, "Item", 0)));
    }

    let negatives: Vec<(&str, Position, Range)> = vec![
        ("metadata value", at("metadata:", "Item", 1), range_of("metadata:", "Item", 1)),
        ("literal value", at("literal:", "Item", 0), range_of("literal:", "Item", 0)),
        ("literal string value", at("literal_string:", "Item", 0), range_of("literal_string:", "Item", 0)),
        ("literal alias value", at("literal_alias:", "Item", 0), range_of("literal_alias:", "Item", 0)),
        ("annotated string metadata", at("annotated_string:", "Item", 1), range_of("annotated_string:", "Item", 1)),
        ("annotated alias metadata", at("annotated_alias:", "Item", 1), range_of("annotated_alias:", "Item", 1)),
        ("user defined cast", at("fake = cast", "Item", 0), range_of("fake = cast", "Item", 0)),
        ("cast parameter", at("parameter_cast =", "Item", 0), range_of("parameter_cast =", "Item", 0)),
        ("cast local", at("assigned_cast =", "Item", 0), range_of("assigned_cast =", "Item", 0)),
        ("cast prospective local", at("prospective_cast =", "Item", 0), range_of("prospective_cast =", "Item", 0)),
    ];

    let mut failures = vec![];

    // hover: the class `Item`, not `str`
    for (name, position, _) in positives.iter() {
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, position.line, position.character).unwrap_or_default();
        if !hover.contains("(class) Item") || hover.contains("str") {
            failures.push(format!("hover of {name} at {position:?}: {hover:?}"));
        }
    }
    for (name, position, _) in negatives.iter() {
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, position.line, position.character).unwrap_or_default();
        if hover.contains("(class) Item") || hover.contains("class Item") {
            failures.push(format!("negative hover of {name} at {position:?}: {hover:?}"));
        }
    }

    // go to definition: `class Item` below the annotations, once
    for (name, position, _) in positives.iter() {
        let locations = common::get_definition_locs(&mut session, file_symbol, file_info, position.line, position.character);
        let on_declaration = locations.iter().any(|location| {
            let range = location.target_selection_range;
            range.start.line == declaration.start.line && range.start.character <= declaration.start.character
                && declaration.end.character <= range.end.character
        });
        if !on_declaration || locations.len() != 1 {
            failures.push(format!("definition of {name} at {position:?}: {locations:?}"));
        }
    }
    for (name, position, _) in negatives.iter() {
        let locations = common::get_definition_locs(&mut session, file_symbol, file_info, position.line, position.character);
        if locations.iter().any(|location| location.target_selection_range.start.line == declaration.start.line) {
            failures.push(format!("negative definition of {name} at {position:?}: {locations:?}"));
        }
    }

    // Find References: every positive occurrence and the declaration, with exact ranges, once; no negative string
    let references = ReferenceFeature::get_references(&mut session, file_symbol, file_info, inner.line, inner.character).unwrap_or_default();
    let mut expected_locations: Vec<Range> = positives.iter().map(|(_, _, range)| *range).collect();
    expected_locations.push(declaration_full);
    expected_locations.sort_by_key(|range| (range.start.line, range.start.character, range.end.line, range.end.character));
    let mut found_locations: Vec<Range> = references.iter().map(|location| location.range).collect();
    found_locations.sort_by_key(|range| (range.start.line, range.start.character, range.end.line, range.end.character));
    if found_locations != expected_locations {
        failures.push(format!("references of Item:\n  found: {found_locations:?}\n  expected: {expected_locations:?}"));
    }
    for (name, _, range) in negatives.iter() {
        if found_locations.contains(range) {
            failures.push(format!("references include {name}: {range:?}"));
        }
    }

    // Finding references to the class that holds the annotations keeps its declaration (its range encloses the
    // annotated strings)
    let holder_declaration_line = line_of("class Holder:") as u32;
    let holder_refs = ReferenceFeature::get_references(&mut session, file_symbol, file_info, holder_declaration_line, 6).unwrap_or_default();
    let holder_declarations: Vec<_> = holder_refs
        .iter()
        .filter(|location| location.range.start == Position { line: holder_declaration_line, character: 0 })
        .collect();
    if holder_declarations.len() != 1 {
        failures.push(format!("references of Holder must have its declaration once: {holder_refs:?}"));
    }

    // rename from several positive positions: the same full edits, with exact ranges and new text; the declaration
    // is edited at its name only
    let mut expected_edit_ranges: Vec<Range> = positives.iter().map(|(_, _, range)| *range).collect();
    expected_edit_ranges.push(declaration);
    let mut expected_edits: Vec<(Range, String)> = expected_edit_ranges.iter().map(|range| (*range, "RenamedItem".to_string())).collect();
    expected_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    for (name, position, _) in positives.iter() {
        let Some(edit) = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
            text_document_position: document_position(&path, *position),
            new_name: "RenamedItem".to_string(),
            work_done_progress_params: WorkDoneProgressParams::default(),
        }) else {
            failures.push(format!("rename from {name} at {position:?}: no edit"));
            continue;
        };
        let mut edits: Vec<(Range, String)> = edit.changes.unwrap().into_values().flatten()
            .map(|edit| (edit.range, edit.new_text))
            .collect();
        edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
        if edits != expected_edits {
            failures.push(format!("rename from {name}:\n  found: {edits:?}\n  expected: {expected_edits:?}"));
        }
    }
    for (name, position, _) in negatives.iter() {
        let edit = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
            text_document_position: document_position(&path, *position),
            new_name: "RenamedItem".to_string(),
            work_done_progress_params: WorkDoneProgressParams::default(),
        });
        let has_edits = edit
            .and_then(|edit| edit.changes)
            .is_some_and(|edits| edits.into_values().any(|edits| !edits.is_empty()));
        if has_edits {
            failures.push(format!("negative rename of {name} at {position:?} produced edits"));
        }
    }

    // renaming `Item` inside the `\N{...}` escape replaces the mapped range only, keeping the surrounding
    // `"list[` and `]"` of the annotation string
    let named_escape_position = at("named_escape:", r"\N{LATIN CAPITAL LETTER I}tem", 0);
    let named_escape_range = range_of("named_escape:", r"\N{LATIN CAPITAL LETTER I}tem", 0);
    if let Some(edit) = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
        text_document_position: document_position(&path, named_escape_position),
        new_name: "RenamedItem".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    }) {
        let named_line = line_of("named_escape:");
        let edits: Vec<_> = edit.changes.unwrap_or_default().into_values().flatten()
            .filter(|edit| edit.range.start.line as usize == named_line)
            .collect();
        if edits.len() != 1 || edits[0].range != named_escape_range || edits[0].new_text != "RenamedItem" {
            failures.push(format!("rename of named escape at {named_escape_range:?}: {edits:?}"));
        } else {
            let text = lines[named_line];
            let start_byte = edits[0].range.start.character as usize;
            let end_byte = edits[0].range.end.character as usize;
            let replaced = format!("{}{}{}", &text[..start_byte], edits[0].new_text, &text[end_byte..]);
            if !replaced.contains("\"list[RenamedItem]\"") {
                failures.push(format!("rename of named escape changed the annotation around the name: {replaced:?}"));
            }
        }
    } else {
        failures.push("rename from the named escape gave no edit".to_string());
    }

    // semantic tokens: names inside annotations are colored once at their exact ranges; `Literal[...]` values and
    // `Annotated` metadata are not.
    let uri = FileMgr::pathname2uri(&path);
    let Ok(Some(SemanticTokensResult::Tokens(tokens))) = Odoo::handle_semantic_tokens(&mut session, SemanticTokensParams {
        text_document: TextDocumentIdentifier { uri: uri.clone() },
        work_done_progress_params: WorkDoneProgressParams::default(),
        partial_result_params: PartialResultParams::default(),
    }) else { panic!("semantic tokens") };
    let mut decoded: Vec<(u32, u32, u32, u32)> = vec![];
    let (mut line, mut start) = (0u32, 0u32);
    for token in &tokens.data {
        if token.delta_line > 0 { line += token.delta_line; start = token.delta_start } else { start += token.delta_start }
        decoded.push((line, start, start + token.length, token.token_type));
    }
    let legend = odoo_ls_server::features::semantic_tokens::SemanticTokensFeature::legend();
    let class_type = legend.token_types.iter().position(|token| *token == lsp_types::SemanticTokenType::CLASS).unwrap() as u32;
    let duplicates: Vec<_> = decoded.iter().enumerate().filter(|(index, token)| {
        decoded[..*index].contains(token)
    }).map(|(_, token)| *token).collect();
    if !duplicates.is_empty() {
        failures.push(format!("duplicate semantic tokens: {duplicates:?}"));
    }
    let tokens_in = |range: Range| -> Vec<(u32, u32, u32)> {
        decoded.iter()
            .filter(|&&(line, start, end, _)| {
                line == range.start.line && start == range.start.character && end == range.end.character
            })
            .map(|&(_, start, end, token_type)| (start, end, token_type))
            .collect()
    };
    let token_overlaps = |token_line: u32, token_start: u32, token_end: u32, range: Range| -> bool {
        if token_line < range.start.line || token_line > range.end.line {
            return false;
        }
        if range.start.line == range.end.line {
            return token_line == range.start.line
                && token_start < range.end.character
                && range.start.character < token_end;
        }
        if token_line == range.start.line {
            return token_end > range.start.character;
        }
        if token_line == range.end.line {
            return token_start < range.end.character;
        }
        true
    };
    let utf16_to_byte = |text: &str, units: u32| -> usize {
        let mut seen = 0u32;
        for (byte, ch) in text.char_indices() {
            if seen >= units {
                return byte;
            }
            let width = ch.len_utf16() as u32;
            if seen + width > units {
                return byte;
            }
            seen += width;
        }
        text.len()
    };
    let source_of_range = |range: Range| -> String {
        if range.start.line != range.end.line {
            return String::new();
        }
        let line_text = lines.get(range.start.line as usize).copied().unwrap_or("");
        let start = utf16_to_byte(line_text, range.start.character);
        let end = utf16_to_byte(line_text, range.end.character);
        line_text.get(start..end).unwrap_or("").to_string()
    };
    for (name, _, range) in positives.iter() {
        let pieces: Vec<Range> = match *name {
            "concat" => concat_tokens.clone(),
            "concat_split_multiline" => split_tokens.clone(),
            _ => vec![*range],
        };
        let mut expected_overlapping: Vec<(u32, u32, u32)> = pieces
            .iter()
            .map(|piece| (piece.start.line, piece.start.character, piece.end.character))
            .collect();
        expected_overlapping.sort();
        let mut found_overlapping: Vec<(u32, u32, u32)> = decoded.iter()
            .filter(|&&(line, start, end, _)| token_overlaps(line, start, end, *range))
            .map(|&(line, start, end, _)| (line, start, end))
            .collect();
        found_overlapping.sort();
        if found_overlapping != expected_overlapping {
            failures.push(format!(
                "semantic token ranges of {name} at {range:?}: found {found_overlapping:?}, expected {expected_overlapping:?}"
            ));
        }
        for piece in pieces.iter() {
            let found = tokens_in(*piece);
            let expected = vec![(piece.start.character, piece.end.character, class_type)];
            if found != expected {
                failures.push(format!("semantic tokens of {name} at {piece:?}: {found:?}, expected {expected:?}"));
            }
        }
        if matches!(*name, "concat" | "concat_split_multiline") {
            for &(token_line, token_start, token_end, _) in decoded.iter()
                .filter(|&&(line, start, end, _)| token_overlaps(line, start, end, *range))
            {
                let token_range = Range {
                    start: Position { line: token_line, character: token_start },
                    end: Position { line: token_line, character: token_end },
                };
                let text = source_of_range(token_range);
                if text.contains(['\'', '"']) || text.chars().any(char::is_whitespace) {
                    failures.push(format!(
                        "semantic token of {name} covers quotes or whitespace at {token_range:?}: {text:?}"
                    ));
                }
            }
        }
    }
    for (name, _, range) in negatives.iter() {
        let found: Vec<_> = decoded.iter()
            .filter(|&&(line, start, end, _)| token_overlaps(line, start, end, *range))
            .copied()
            .collect();
        if !found.is_empty() {
            failures.push(format!("semantic tokens overlap {name} at {range:?}: {found:?}"));
        }
    }

    // attribute annotation `"Outer.Inner"`: hover, definition, references, rename on the attribute name
    let inner_attr_marker = "attribute:";
    let attribute_inner = at(inner_attr_marker, "Inner", 0);
    let attribute_inner_range = range_of(inner_attr_marker, "Inner", 0);
    let attribute_outer_range = range_of(inner_attr_marker, "Outer", 0);
    let inner_declaration = range_of("class Inner:", "Inner", 0);
    for (name, range) in [("Outer", attribute_outer_range), ("Inner", attribute_inner_range)] {
        let found = tokens_in(range);
        let expected = vec![(range.start.character, range.end.character, class_type)];
        if found != expected {
            failures.push(format!("semantic tokens of attribute annotation {name} at {range:?}: {found:?}, expected {expected:?}"));
        }
    }
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, attribute_inner.line, attribute_inner.character).unwrap_or_default();
    if !hover.contains("(class) Inner") || hover.contains("str") {
        failures.push(format!("hover of attribute annotation Inner: {hover:?}"));
    }
    let locations = common::get_definition_locs(&mut session, file_symbol, file_info, attribute_inner.line, attribute_inner.character);
    if locations.len() != 1 || locations[0].target_selection_range.start.line != inner_declaration.start.line {
        failures.push(format!("definition of attribute annotation Inner: {locations:?}"));
    }
    let attr_references = ReferenceFeature::get_references(&mut session, file_symbol, file_info, attribute_inner.line, attribute_inner.character).unwrap_or_default();
    let attr_ranges: Vec<Range> = attr_references.iter().map(|location| location.range).collect();
    if !attr_ranges.contains(&attribute_inner_range) || attr_ranges.len() != 2 {
        failures.push(format!("references of Inner must be its declaration and attribute annotation once: {attr_ranges:?}"));
    }
    let mut attr_edits: Vec<(Range, String)> = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
        text_document_position: document_position(&path, attribute_inner),
        new_name: "RenamedInner".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).and_then(|edit| edit.changes).map(|changes| changes.into_values().flatten().map(|edit| (edit.range, edit.new_text)).collect()).unwrap_or_default();
    attr_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    let mut expected_attr_edits = vec![
        (attribute_inner_range, "RenamedInner".to_string()),
        (inner_declaration, "RenamedInner".to_string()),
    ];
    expected_attr_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    if attr_edits != expected_attr_edits {
        failures.push(format!("rename of Inner edits:\n  found: {attr_edits:?}\n  expected: {expected_attr_edits:?}"));
    }

    // non-ASCII identifier inside a string annotation
    let unicode_annotation = at("unicode:", "Élément", 0);
    let unicode_range = range_of("unicode:", "Élément", 0);
    let unicode_declaration = range_of("class Élément:", "Élément", 0);
    let unicode_declaration_full = full_declaration(line_of("class Élément:"));
    let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, unicode_annotation.line, unicode_annotation.character).unwrap_or_default();
    if !hover.contains("(class) Élément") || hover.contains("str") {
        failures.push(format!("hover of unicode annotation: {hover:?}"));
    }
    let locations = common::get_definition_locs(&mut session, file_symbol, file_info, unicode_annotation.line, unicode_annotation.character);
    if locations.len() != 1 || locations[0].target_selection_range.start.line != unicode_declaration.start.line {
        failures.push(format!("definition of unicode annotation: {locations:?}"));
    }
    let unicode_references = ReferenceFeature::get_references(&mut session, file_symbol, file_info, unicode_annotation.line, unicode_annotation.character).unwrap_or_default();
    let unicode_ranges: Vec<Range> = unicode_references.iter().map(|location| location.range).collect();
    if !unicode_ranges.contains(&unicode_range) || !unicode_ranges.contains(&unicode_declaration_full) || unicode_ranges.len() != 2 {
        failures.push(format!("references of unicode annotation: {unicode_ranges:?}"));
    }
    let mut unicode_edits: Vec<(Range, String)> = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
        text_document_position: document_position(&path, unicode_annotation),
        new_name: "Renommé".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).and_then(|edit| edit.changes).map(|changes| changes.into_values().flatten().map(|edit| (edit.range, edit.new_text)).collect()).unwrap_or_default();
    unicode_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    let mut expected_unicode_edits = vec![
        (unicode_range, "Renommé".to_string()),
        (unicode_declaration, "Renommé".to_string()),
    ];
    expected_unicode_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    if unicode_edits != expected_unicode_edits {
        failures.push(format!("rename of unicode annotation:\n  found: {unicode_edits:?}\n  expected: {expected_unicode_edits:?}"));
    }
    let unicode_token_expected = vec![(unicode_range.start.character, unicode_range.end.character, class_type)];
    let unicode_tokens = tokens_in(unicode_range);
    if unicode_tokens != unicode_token_expected {
        failures.push(format!("semantic tokens of unicode annotation: {unicode_tokens:?}, expected {unicode_token_expected:?}"));
    }

    // PEP 695 type parameter named in a string annotation: definition, references, rename and token type
    let type_param_marker = "def generic[T]";
    let type_param_position = at(type_param_marker, "T", 0);
    let type_param_range = range_of(type_param_marker, "T", 0);
    let generic_line = line_of(type_param_marker);
    let generic_annotation_positions: Vec<Position> = ["x: \"list[T]\"", "\"T\""].iter().flat_map(|needle| {
        let byte = lines[generic_line].find(needle).unwrap();
        let offset = if *needle == "x: \"list[T]\"" { byte + needle.find('T').unwrap() } else { byte + 1 };
        [position(generic_line, offset)]
    }).collect();
    let generic_ranges: Vec<Range> = ["x: \"list[T]\"", "\"T\""].iter().flat_map(|needle| {
        let byte = lines[generic_line].find(needle).unwrap();
        let offset = if *needle == "x: \"list[T]\"" { byte + needle.find('T').unwrap() } else { byte + 1 };
        [range_on(generic_line, offset, 1)]
    }).collect();
    for (index, position) in generic_annotation_positions.iter().enumerate() {
        let locations = common::get_definition_locs(&mut session, file_symbol, file_info, position.line, position.character);
        let on_param = locations.iter().any(|location| {
            let range = location.target_selection_range;
            range.start.line == type_param_position.line && range.start.character <= type_param_position.character
                && type_param_position.character <= range.end.character
        });
        if !on_param || locations.len() != 1 {
            failures.push(format!("definition of generic string T #{index}: {locations:?}"));
        }
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, position.line, position.character).unwrap_or_default();
        if !hover.contains("T: T") || hover.contains("str") {
            failures.push(format!("hover of generic string T #{index} must show the type parameter T: {hover:?}"));
        }
        let refs = ReferenceFeature::get_references(&mut session, file_symbol, file_info, position.line, position.character).unwrap_or_default();
        let mut ranges: Vec<Range> = refs.iter().map(|location| location.range).collect();
        ranges.sort_by_key(|range| (range.start.line, range.start.character, range.end.line, range.end.character));
        let mut expected_ranges = vec![type_param_range, generic_ranges[0], generic_ranges[1]];
        expected_ranges.sort_by_key(|range| (range.start.line, range.start.character, range.end.line, range.end.character));
        if ranges != expected_ranges {
            failures.push(format!("references of generic T #{index}:\n  found: {ranges:?}\n  expected: {expected_ranges:?}"));
        }
    }
    let mut generic_edits: Vec<(Range, String)> = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
        text_document_position: document_position(&path, generic_annotation_positions[0]),
        new_name: "U".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).and_then(|edit| edit.changes).map(|changes| changes.into_values().flatten().map(|edit| (edit.range, edit.new_text)).collect()).unwrap_or_default();
    generic_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    let mut expected_generic_edits = vec![
        (type_param_range, "U".to_string()),
        (generic_ranges[0], "U".to_string()),
        (generic_ranges[1], "U".to_string()),
    ];
    expected_generic_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    if generic_edits != expected_generic_edits {
        failures.push(format!("rename of generic T:\n  found: {generic_edits:?}\n  expected: {expected_generic_edits:?}"));
    }
    let type_parameter_type = legend.token_types.iter().position(|token| *token == lsp_types::SemanticTokenType::TYPE_PARAMETER).unwrap() as u32;
    for (index, range) in generic_ranges.iter().enumerate() {
        let token_types: Vec<u32> = tokens_in(*range).into_iter().map(|(_, _, token_type)| token_type).collect();
        if token_types != [type_parameter_type] {
            failures.push(format!("semantic tokens of generic string T #{index} at {range:?}: {token_types:?}"));
        }
    }

    // PEP 695 type parameter of a `type` alias named in a string annotation: definition, references, rename, token
    let alias_marker = "type Alias[T] = \"list[T]\"";
    let alias_parameter_range = range_of(alias_marker, "T", 0);
    let alias_string_position = at(alias_marker, "T", 1);
    let alias_string_range = range_of(alias_marker, "T", 1);
    let locations = common::get_definition_locs(&mut session, file_symbol, file_info, alias_string_position.line, alias_string_position.character);
    let on_alias_param = locations.len() == 1 && {
        let range = locations[0].target_selection_range;
        range.start.line == alias_parameter_range.start.line
            && range.start.character <= alias_parameter_range.start.character
            && alias_parameter_range.end.character <= range.end.character
    };
    if !on_alias_param {
        failures.push(format!("definition of T in the type alias string annotation: {locations:?}"));
    }
    let alias_hover = common::get_hover_markdown(&mut session, file_symbol, file_info, alias_string_position.line, alias_string_position.character).unwrap_or_default();
    if !alias_hover.contains("T: T") || alias_hover.contains("str") {
        failures.push(format!("hover of T in the type alias string annotation must show the type parameter T: {alias_hover:?}"));
    }
    let alias_refs = ReferenceFeature::get_references(&mut session, file_symbol, file_info, alias_string_position.line, alias_string_position.character).unwrap_or_default();
    let mut alias_ranges: Vec<Range> = alias_refs.iter().map(|location| location.range).collect();
    alias_ranges.sort_by_key(|range| (range.start.line, range.start.character, range.end.line, range.end.character));
    let mut expected_alias_ranges = vec![alias_parameter_range, alias_string_range];
    expected_alias_ranges.sort_by_key(|range| (range.start.line, range.start.character, range.end.line, range.end.character));
    if alias_ranges != expected_alias_ranges {
        failures.push(format!(
            "references of T in the type alias string annotation:\n  found: {alias_ranges:?}\n  expected: {expected_alias_ranges:?}"
        ));
    }
    let mut alias_edits: Vec<(Range, String)> = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
        text_document_position: document_position(&path, alias_string_position),
        new_name: "U".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).and_then(|edit| edit.changes).map(|changes| changes.into_values().flatten().map(|edit| (edit.range, edit.new_text)).collect()).unwrap_or_default();
    alias_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    let mut expected_alias_edits = vec![
        (alias_parameter_range, "U".to_string()),
        (alias_string_range, "U".to_string()),
    ];
    expected_alias_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    if alias_edits != expected_alias_edits {
        failures.push(format!("rename of T in the type alias string annotation:\n  found: {alias_edits:?}\n  expected: {expected_alias_edits:?}"));
    }
    let alias_token_types: Vec<u32> = tokens_in(alias_string_range).into_iter().map(|(_, _, token_type)| token_type).collect();
    if alias_token_types != [type_parameter_type] {
        failures.push(format!("semantic tokens of T in the type alias string annotation: {alias_token_types:?}"));
    }

    // a variable bound to the class inside a string annotation: navigation and a `variable` semantic token
    let var_alias_marker = "var_alias:";
    let var_alias_position = at(var_alias_marker, "AliasToItem", 0);
    let var_alias_range = range_of(var_alias_marker, "AliasToItem", 0);
    let alias_decl_marker = "AliasToItem = Item";
    let alias_decl_range = range_of(alias_decl_marker, "AliasToItem", 0);
    let var_alias_hover = common::get_hover_markdown(&mut session, file_symbol, file_info, var_alias_position.line, var_alias_position.character).unwrap_or_default();
    if !var_alias_hover.contains("AliasToItem: Item") || var_alias_hover.contains("str") {
        failures.push(format!("hover of variable alias in a string annotation must show the alias bound to Item: {var_alias_hover:?}"));
    }
    let var_alias_locations = common::get_definition_locs(&mut session, file_symbol, file_info, var_alias_position.line, var_alias_position.character);
    let on_alias_decl = var_alias_locations.len() == 1 && {
        let range = var_alias_locations[0].target_selection_range;
        range.start.line == alias_decl_range.start.line
            && range.start.character <= alias_decl_range.start.character
            && alias_decl_range.end.character <= range.end.character
    };
    if !on_alias_decl {
        failures.push(format!("definition of AliasToItem in a string annotation: {var_alias_locations:?}"));
    }
    let var_alias_refs = ReferenceFeature::get_references(&mut session, file_symbol, file_info, var_alias_position.line, var_alias_position.character).unwrap_or_default();
    let mut var_alias_ranges: Vec<Range> = var_alias_refs.iter().map(|location| location.range).collect();
    var_alias_ranges.sort_by_key(|range| (range.start.line, range.start.character, range.end.line, range.end.character));
    let mut expected_var_alias_ranges = vec![alias_decl_range, var_alias_range];
    expected_var_alias_ranges.sort_by_key(|range| (range.start.line, range.start.character, range.end.line, range.end.character));
    if var_alias_ranges != expected_var_alias_ranges {
        failures.push(format!(
            "references of AliasToItem:\n  found: {var_alias_ranges:?}\n  expected: {expected_var_alias_ranges:?}"
        ));
    }
    let mut var_alias_edits: Vec<(Range, String)> = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
        text_document_position: document_position(&path, var_alias_position),
        new_name: "RenamedAlias".to_string(),
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).and_then(|edit| edit.changes).map(|changes| changes.into_values().flatten().map(|edit| (edit.range, edit.new_text)).collect()).unwrap_or_default();
    var_alias_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    let mut expected_var_alias_edits = vec![
        (alias_decl_range, "RenamedAlias".to_string()),
        (var_alias_range, "RenamedAlias".to_string()),
    ];
    expected_var_alias_edits.sort_by_key(|(range, _)| (range.start.line, range.start.character, range.end.line, range.end.character));
    if var_alias_edits != expected_var_alias_edits {
        failures.push(format!(
            "rename of AliasToItem:\n  found: {var_alias_edits:?}\n  expected: {expected_var_alias_edits:?}"
        ));
    }
    let variable_type = legend.token_types.iter().position(|token| *token == lsp_types::SemanticTokenType::VARIABLE).unwrap() as u32;
    let var_alias_token_expected = vec![(var_alias_range.start.character, var_alias_range.end.character, variable_type)];
    let var_alias_tokens = tokens_in(var_alias_range);
    if var_alias_tokens != var_alias_token_expected {
        failures.push(format!("semantic tokens of variable alias: {var_alias_tokens:?}, expected {var_alias_token_expected:?}"));
    }

    // malformed and empty annotation strings neither parse as annotations nor panic, and do not resolve, reference
    // or rename the Item class
    for marker in ["bad_syntax:", "empty_string:"] {
        let line = line_of(marker);
        let text = lines[line];
        let quote = text.find('"').unwrap_or_else(|| panic!("no string in `{text}`"));
        let character = (quote + 1) as u32;
        let hover = common::get_hover_markdown(&mut session, file_symbol, file_info, line as u32, character).unwrap_or_default();
        if hover.contains("Item") || hover.contains("class Item") {
            failures.push(format!("malformed annotation `{marker}` hovered as Item: {hover:?}"));
        }
        let locations = common::get_definition_locs(&mut session, file_symbol, file_info, line as u32, character);
        if locations.iter().any(|location| location.target_selection_range.start.line == declaration.start.line) {
            failures.push(format!("malformed annotation `{marker}` resolved to Item: {locations:?}"));
        }
        let references = ReferenceFeature::get_references(&mut session, file_symbol, file_info, line as u32, character).unwrap_or_default();
        if references.iter().any(|location| location.range.start.line == declaration.start.line) {
            failures.push(format!("malformed annotation `{marker}` referenced Item: {references:?}"));
        }
        let rename = odoo_ls_server::features::rename::RenameFeature::rename(&mut session, lsp_types::RenameParams {
            text_document_position: document_position(&path, Position { line: line as u32, character }),
            new_name: "RenamedItem".to_string(),
            work_done_progress_params: WorkDoneProgressParams::default(),
        });
        let has_edits = rename
            .and_then(|edit| edit.changes)
            .is_some_and(|changes| changes.into_values().any(|edits| !edits.is_empty()));
        if has_edits {
            failures.push(format!("malformed annotation `{marker}` produced a rename edit"));
        }
        let literal_range = Range {
            start: position(line, quote),
            end: position(line, text.len()),
        };
        let token_hits: Vec<_> = decoded
            .iter()
            .filter(|&&(token_line, start, end, _)| token_overlaps(token_line, start, end, literal_range))
            .copied()
            .collect();
        if !token_hits.is_empty() {
            failures.push(format!("malformed annotation `{marker}` got semantic tokens: {token_hits:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
