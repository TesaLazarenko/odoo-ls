//! Helpers of the tests of editing: a document that the test changes the way a client does (`didChange` with the
//! full text and the next version), and requests at positions of its current text.
#![allow(dead_code)]

use lsp_types::{
    DidChangeTextDocumentParams, DidCloseTextDocumentParams, DidOpenTextDocumentParams, GotoDefinitionParams,
    GotoDefinitionResponse, HoverContents, HoverParams, Position, ReferenceContext, ReferenceParams,
    TextDocumentContentChangeEvent, TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams, Uri,
    VersionedTextDocumentIdentifier,
};
use odoo_ls_server::core::build_scheduler::BuildScheduler;
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::Odoo;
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
