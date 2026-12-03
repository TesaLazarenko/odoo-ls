use std::env;
use std::path::Path;

use lsp_types::{
    DocumentHighlightParams, FoldingRangeKind, FoldingRangeParams, PartialResultParams, Position, SignatureHelpParams,
    TextDocumentIdentifier, TextDocumentPositionParams, WorkDoneProgressParams,
};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::features::document_highlight::DocumentHighlightFeature;
use odoo_ls_server::features::folding_range::FoldingRangeFeature;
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
            // `global VALUE` is not found by the references, with or without `+=`
            let expected: Vec<(u32, u32)> = uses(name).into_iter()
                .filter(|&(line, _)| !content.lines().nth(line as usize).unwrap().contains("global")).collect();
            assert_eq!(renamed(&mut session, &path, at, "renamed"), expected, "rename from {needle}");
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
