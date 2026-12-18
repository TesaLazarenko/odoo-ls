//! Helpers of the tests of editing: a document that the test changes the way a client does (`didChange` with the
//! full text and the next version), requests at positions of its *current* text, and a report that collects
//! the failures of many checks instead of stopping at the first.
#![allow(dead_code)]

use std::panic::{catch_unwind, AssertUnwindSafe};

use lsp_types::{
    SemanticTokensParams, SemanticTokensResult,
    CompletionItem, CompletionParams, CompletionResponse, Diagnostic, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DocumentSymbol, DocumentSymbolResponse, FoldingRangeParams, GotoDefinitionParams, GotoDefinitionResponse,
    HoverContents, HoverParams, NumberOrString, Position, ReferenceContext, ReferenceParams, RenameParams,
    TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams, Uri,
    VersionedTextDocumentIdentifier,
};
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::file_mgr::{FileInfo, FileMgr};
use odoo_ls_server::core::odoo::Odoo;
use odoo_ls_server::features::document_symbols::DocumentSymbolFeature;
use odoo_ls_server::features::folding_range::FoldingRangeFeature;
use odoo_ls_server::features::rename::RenameFeature;
use odoo_ls_server::threads::SessionInfo;

/// The position of byte `offset` of `text`, in UTF-16 units like the client counts.
pub fn position_of_offset(text: &str, offset: usize) -> Position {
    let line_start = text[..offset].rfind('\n').map_or(0, |nl| nl + 1);
    Position::new(
        text[..offset].matches('\n').count() as u32,
        text[line_start..offset].encode_utf16().count() as u32,
    )
}

/// A file the test opens (or only reads, when `open` is false) and changes the way an editor does.
pub struct Doc {
    pub path: String,
    uri: Uri,
    language_id: &'static str,
    /// What is on disk
    original: String,
    /// What the server holds for the open file
    text: String,
    version: i32,
    pub open: bool,
    /// Never opened by the test: only read for the positions it holds
    pub readonly: bool,
}

impl Doc {
    fn make(path: &str) -> Doc {
        let original = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let language_id = if path.ends_with(".xml") { "xml" } else if path.ends_with(".py") { "python" } else { "javascript" };
        Doc { path: path.to_string(), uri: FileMgr::pathname2uri(path), language_id, text: original.clone(), original, version: 1, open: false, readonly: false }
    }

    /// `didOpen` with the text of the disk.
    pub fn open(session: &mut SessionInfo, path: &str) -> Doc {
        let mut doc = Doc::make(path);
        doc.send_open(session, doc.original.clone());
        doc
    }

    /// A file only read for the positions it holds: never opened.
    pub fn unopened(path: &str) -> Doc {
        Doc { readonly: true, ..Doc::make(path) }
    }

    fn send_open(&mut self, session: &mut SessionInfo, text: String) {
        self.version = 1;
        Odoo::handle_did_open(session, DidOpenTextDocumentParams {
            text_document: TextDocumentItem { uri: self.uri.clone(), language_id: self.language_id.to_string(), version: 1, text: text.clone() },
        });
        self.text = text;
        self.open = true;
        BuildScheduler::process_rebuilds(session, false);
    }

    /// `didOpen` of the editor buffer `text`, which is not what the disk holds.
    pub fn open_text(session: &mut SessionInfo, path: &str, text: &str) -> Doc {
        let mut doc = Doc::make(path);
        doc.send_open(session, text.to_string());
        doc
    }

    /// Close the file (if open) and open it again with the buffer `text`.
    pub fn reopen_text(&mut self, session: &mut SessionInfo, text: &str) {
        self.close(session);
        self.send_open(session, text.to_string());
    }

    /// `didClose`: the server reads the disk again.
    pub fn close(&mut self, session: &mut SessionInfo) {
        if self.open {
            Odoo::handle_did_close(session, DidCloseTextDocumentParams { text_document: TextDocumentIdentifier { uri: self.uri.clone() } });
            self.open = false;
            self.text = self.original.clone();
            BuildScheduler::process_rebuilds(session, false);
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn original(&self) -> &str {
        &self.original
    }

    /// `didChange` with the whole `text` and the next version.
    pub fn set_text(&mut self, session: &mut SessionInfo, text: &str) {
        assert!(self.open, "{} is not open", self.path);
        self.version += 1;
        Odoo::handle_did_change(session, DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier { uri: self.uri.clone(), version: self.version },
            content_changes: vec![TextDocumentContentChangeEvent { range: None, range_length: None, text: text.to_string() }],
        });
        self.text = text.to_string();
        BuildScheduler::process_rebuilds(session, false);
    }

    /// `set_text` of a text with marks: each char of `marks` is removed from `marked` (it must occur once) and
    /// gives the position it stood at.
    pub fn set_marked(&mut self, session: &mut SessionInfo, marked: &str, marks: &[char]) -> Vec<Position> {
        let (text, positions) = unmark(marked, marks);
        self.set_text(session, &text);
        positions
    }

    /// The text of the disk again; the file is opened again if it was closed.
    pub fn reset(&mut self, session: &mut SessionInfo) {
        if self.readonly {
            return;
        }
        if !self.open {
            let original = self.original.clone();
            self.send_open(session, original);
        } else if self.text != self.original {
            let original = self.original.clone();
            self.set_text(session, &original);
        }
    }

    /// The position of the `|` of `snippet`, which occurs once in the current text.
    pub fn at(&self, snippet: &str) -> Position {
        position_in(&self.text, snippet).unwrap_or_else(|e| panic!("{e} in {}", self.path))
    }

    /// The line holding `snippet` (a `|` is allowed) in the current text.
    pub fn line(&self, snippet: &str) -> u32 {
        self.at(&if snippet.contains('|') { snippet.to_string() } else { format!("|{snippet}") }).line
    }

    /// `(path, line, character)` of the `|` of `snippet`.
    pub fn site(&self, snippet: &str) -> (String, u32, u32) {
        let position = self.at(snippet);
        (self.path.clone(), position.line, position.character)
    }

    fn position_params(&self, position: Position) -> TextDocumentPositionParams {
        TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: self.uri.clone() }, position }
    }
}

/// The position of the `|` of `snippet` in `text`, where `snippet` (without the `|`) occurs once.
pub fn position_in(text: &str, snippet: &str) -> Result<Position, String> {
    let caret = snippet.find('|').ok_or_else(|| format!("{snippet:?} has no `|`"))?;
    let needle = snippet.replace('|', "");
    let mut found = text.match_indices(&needle);
    let Some((start, _)) = found.next() else { return Err(format!("{snippet:?} not found")) };
    if found.next().is_some() {
        return Err(format!("{snippet:?} occurs more than once"));
    }
    Ok(position_of_offset(text, start + caret))
}

/// `marked` without its marks, and the position of each mark of `marks` (in the order of `marks`).
pub fn unmark(marked: &str, marks: &[char]) -> (String, Vec<Position>) {
    let mut offsets = vec![];
    let mut text = String::new();
    for c in marked.chars() {
        if marks.contains(&c) {
            offsets.push((c, text.len()));
        } else {
            text.push(c);
        }
    }
    let positions = marks.iter().map(|mark| {
        let mut found = offsets.iter().filter(|(c, _)| c == mark);
        let (_, offset) = found.next().unwrap_or_else(|| panic!("mark {mark:?} missing in {marked:?}"));
        assert!(found.next().is_none(), "mark {mark:?} twice in {marked:?}");
        position_of_offset(&text, *offset)
    }).collect();
    (text, positions)
}

// — requests, answered with nothing when the server answers nothing —

pub fn hover_at(session: &mut SessionInfo, doc: &Doc, position: Position) -> Option<String> {
    let hover = Odoo::handle_hover(session, HoverParams {
        text_document_position_params: doc.position_params(position),
        work_done_progress_params: Default::default(),
    }).ok()??;
    match hover.contents {
        HoverContents::Markup(markup) => Some(markup.value),
        contents => panic!("unexpected hover contents: {contents:?}"),
    }
}

/// `(path, start line)` of each target, sorted.
pub fn definitions_at(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<(String, u32)> {
    let response = Odoo::handle_goto_definition(session, GotoDefinitionParams {
        text_document_position_params: doc.position_params(position),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).ok().flatten();
    let targets = match response {
        None => vec![],
        Some(GotoDefinitionResponse::Scalar(location)) => vec![(location.uri, location.range)],
        Some(GotoDefinitionResponse::Array(locations)) => locations.into_iter().map(|l| (l.uri, l.range)).collect(),
        Some(GotoDefinitionResponse::Link(links)) => links.into_iter().map(|l| (l.target_uri, l.target_range)).collect(),
    };
    let mut found: Vec<(String, u32)> = targets.into_iter().map(|(uri, range)| (FileMgr::uri2pathname(uri.as_str()), range.start.line)).collect();
    found.sort();
    found.dedup();
    found
}

pub fn completions_at(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<CompletionItem> {
    let response = Odoo::handle_autocomplete(session, CompletionParams {
        text_document_position: doc.position_params(position),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
        context: None,
    }).ok().flatten();
    match response {
        None => vec![],
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
    }
}

/// The labels of the completion, sorted.
pub fn labels_at(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<String> {
    let mut labels: Vec<String> = completions_at(session, doc, position).into_iter().map(|item| item.label).collect();
    labels.sort();
    labels
}

/// `(path, line, character)` of each reference, sorted.
pub fn references_at(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<(String, u32, u32)> {
    let locations = Odoo::handle_references(session, ReferenceParams {
        text_document_position: doc.position_params(position),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
        context: ReferenceContext { include_declaration: true },
    }).ok().flatten().unwrap_or_default();
    let mut found: Vec<(String, u32, u32)> = locations.into_iter()
        .map(|l| (FileMgr::uri2pathname(l.uri.as_str()), l.range.start.line, l.range.start.character))
        .collect();
    found.sort();
    found
}

/// Names of the outline, nested ones flat, in order.
pub fn outline(session: &mut SessionInfo, doc: &Doc) -> Vec<String> {
    fn flat(symbols: &[DocumentSymbol], out: &mut Vec<String>) {
        for symbol in symbols {
            out.push(symbol.name.clone());
            flat(symbol.children.as_deref().unwrap_or_default(), out);
        }
    }
    let Some(key) = session.file_mgr().get_file_info(&doc.path) else { return vec![] };
    let mut names = vec![];
    match DocumentSymbolFeature::get_symbols(session, key) {
        Some(DocumentSymbolResponse::Nested(symbols)) => flat(&symbols, &mut names),
        Some(DocumentSymbolResponse::Flat(symbols)) => names.extend(symbols.into_iter().map(|s| s.name)),
        None => {}
    }
    names
}

/// `(start line, end line)` of each fold.
pub fn folds(session: &mut SessionInfo, doc: &Doc) -> Vec<(u32, u32)> {
    let ranges = FoldingRangeFeature::get(session, FoldingRangeParams {
        text_document: TextDocumentIdentifier { uri: doc.uri.clone() },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).unwrap_or_default();
    ranges.into_iter().map(|r| (r.start_line, r.end_line)).collect()
}

/// Whether the server offers to rename at `position`, and what it would edit (`(path, line)` of each edit).
pub fn rename_at(session: &mut SessionInfo, doc: &Doc, position: Position, new_name: &str) -> (bool, Option<Vec<(String, u32)>>) {
    let prepared = RenameFeature::prepare(session, doc.position_params(position)).is_some();
    let edit = RenameFeature::rename(session, RenameParams {
        text_document_position: doc.position_params(position),
        new_name: new_name.to_string(),
        work_done_progress_params: Default::default(),
    });
    let edits = edit.map(|edit| {
        let mut edits: Vec<(String, u32)> = edit.changes.unwrap_or_default().into_iter()
            .flat_map(|(uri, edits)| edits.into_iter().map(move |e| (FileMgr::uri2pathname(uri.as_str()), e.range.start.line)))
            .collect();
        edits.sort();
        edits
    });
    (prepared, edits)
}

/// Number of semantic tokens of the file (the answer is what matters little: the request must not crash).
pub fn token_count(session: &mut SessionInfo, doc: &Doc) -> usize {
    let answer = Odoo::handle_semantic_tokens(session, SemanticTokensParams {
        text_document: TextDocumentIdentifier { uri: doc.uri.clone() },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    });
    match answer {
        Ok(Some(SemanticTokensResult::Tokens(tokens))) => tokens.data.len(),
        _ => 0,
    }
}

/// The diagnostics of the file as the client gets them.
pub fn diagnostics_of(session: &mut SessionInfo, path: &str) -> Vec<Diagnostic> {
    let Some(key) = session.file_mgr().get_file_info(path) else { return vec![] };
    FileInfo::lsp_diagnostics(session, key).map(|(_, diagnostics, _)| diagnostics).unwrap_or_default()
}

pub fn code_of(diagnostic: &Diagnostic) -> String {
    match &diagnostic.code {
        Some(NumberOrString::String(code)) => code.clone(),
        other => format!("{other:?}"),
    }
}

// — assertions that name what they check —

#[track_caller]
pub fn expect_hover(session: &mut SessionInfo, doc: &Doc, position: Position, expected: &str) {
    let hover = hover_at(session, doc, position);
    assert!(
        hover.as_deref().is_some_and(|h| h.contains(expected)),
        "hover is {hover:?}, expected it to contain {expected:?}"
    );
}

/// The definition at `position` lands in `target`, on the line holding `target_snippet` of its current text.
#[track_caller]
pub fn expect_definition(session: &mut SessionInfo, doc: &Doc, position: Position, target: &Doc, target_snippet: &str) {
    let expected = (target.path.clone(), target.at(target_snippet).line);
    let found = definitions_at(session, doc, position);
    assert!(found.contains(&expected), "definition is {found:?}, expected {expected:?} ({target_snippet:?})");
}

#[track_caller]
pub fn expect_labels(session: &mut SessionInfo, doc: &Doc, position: Position, expected: &[&str]) {
    let labels = labels_at(session, doc, position);
    let missing: Vec<&&str> = expected.iter().filter(|e| !labels.iter().any(|l| l == **e)).collect();
    assert!(missing.is_empty(), "completion lacks {missing:?}, offers {} items: {:?}", labels.len(), &labels[..labels.len().min(40)]);
}

#[track_caller]
pub fn expect_no_labels(session: &mut SessionInfo, doc: &Doc, position: Position, unexpected: &[&str]) {
    let labels = labels_at(session, doc, position);
    let offered: Vec<&&str> = unexpected.iter().filter(|u| labels.iter().any(|l| l == **u)).collect();
    assert!(offered.is_empty(), "completion offers {offered:?} ({} items)", labels.len());
}

// — the report —

/// Runs checks one after the other and keeps what failed, so that a red check does not hide the ones after it.
#[derive(Default)]
pub struct Report {
    ran: usize,
    failures: Vec<String>,
}

impl Report {
    pub fn check(&mut self, label: impl AsRef<str>, check: impl FnOnce()) {
        self.ran += 1;
        if let Err(payload) = catch_unwind(AssertUnwindSafe(check)) {
            let message = payload.downcast_ref::<String>().cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_else(|| "panic".to_string());
            self.failures.push(format!("[{}] {}", label.as_ref(), message));
        }
    }

    /// Fails with every failed check, all of them.
    pub fn finish(self, what: &str) {
        eprintln!("{what}: {} checks, {} failed", self.ran, self.failures.len());
        assert!(self.failures.is_empty(), "{what}: {} of {} checks failed:\n{}", self.failures.len(), self.ran, self.failures.join("\n"));
    }
}

impl Report {
    /// Fails with the failed checks grouped by their message: how many, and the first labels. For sweeps of hundreds of states.
    pub fn finish_grouped(self, what: &str) {
        eprintln!("{what}: {} checks, {} failed", self.ran, self.failures.len());
        let mut groups: Vec<(String, Vec<String>)> = vec![];
        for failure in &self.failures {
            let (label, message) = failure.split_once("] ").unwrap_or(("", failure));
            let message: String = message.chars().take(300).collect();
            match groups.iter_mut().find(|(m, _)| *m == message) {
                Some((_, labels)) => labels.push(label.to_string()),
                None => groups.push((message, vec![label.to_string()])),
            }
        }
        let text: Vec<String> = groups.iter().map(|(m, labels)| format!("{} x {m}\n    e.g. {}", labels.len(), labels.iter().take(3).cloned().collect::<Vec<_>>().join(" | "))).collect();
        assert!(self.failures.is_empty(), "{what}: {} of {} checks failed:\n{}", self.failures.len(), self.ran, text.join("\n"));
    }
}
