//! What the registry key tests share: the temporary addons root, the session (with TypeScript when
//! `TYPESCRIPT_COMMAND` is set, without it otherwise: these features need no TypeScript answer, and must give the
//! same answers with it), and requests that keep the whole range of every answer.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};

use assert_fs::TempDir;
use crossbeam_channel::Receiver;
use lsp_types::{
    CompletionItem, CompletionParams, CompletionResponse, CompletionTextEdit, GotoDefinitionParams, GotoDefinitionResponse,
    Position, Range, ReferenceContext, ReferenceParams, TextDocumentIdentifier, TextDocumentPositionParams,
};
use odoo_ls_server::S;
use odoo_ls_server::core::config::{ConfigEntry, ConfigKey};
use odoo_ls_server::core::file_mgr::FileMgr;
use odoo_ls_server::core::odoo::{Odoo, SyncOdoo};
use odoo_ls_server::threads::{SessionInfo, ThreadMessage};
use odoo_ls_server::utils::PathSanitizer;

use crate::common;
use crate::js_owl_helpers::edit::*;

/// The version the suite runs on, before the server exists (`ODOO_VERSION`, 18.0 when unset); the files differ by it
pub fn odoo_major() -> u32 {
    std::env::var("ODOO_VERSION").ok().and_then(|v| v.split('.').next().and_then(|m| m.parse().ok())).unwrap_or(18)
}

pub struct Rig {
    pub _temp: TempDir,
    pub root: PathBuf,
    pub major: u32,
    pub typescript: Option<String>,
}

impl Rig {
    /// `module_keys` (and `module_keys_far` when `with_far`) in a new addons root
    pub fn new(with_far: bool) -> Rig {
        let temp = TempDir::new().expect("temp addons root");
        let root = fs::canonicalize(temp.path()).unwrap();
        let major = odoo_major();
        crate::registry_fixture::write_all(&root, major, with_far);
        Rig { _temp: temp, root, major, typescript: common::typescript_command() }
    }

    pub fn path(&self, relative: &str) -> String {
        self.root.join(relative).sanitize()
    }

    /// The server whose workspace is this root only; `extra_addons` are addons paths that are not in it.
    /// With `dependencies`, `modules_scope = "dependencies"`.
    pub fn server(&self, dependencies: bool, extra_addons: &[&Path]) -> (SyncOdoo, ConfigEntry) {
        let (mut odoo, mut config) = match &self.typescript {
            Some(command) => common::setup_server_with_typescript(true, command),
            None => common::setup_server(true),
        };
        let test_addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("data").join("addons");
        // `web` is in the addons of Odoo, not in `odoo/addons`, which the server adds by itself
        let community = std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH");
        let mut addons = vec![Path::new(&community).join("addons").sanitize(), self.root.sanitize()];
        addons.extend(extra_addons.iter().map(|p| p.sanitize()));
        config.set_string_list(ConfigKey::AddonsPaths, addons);
        if dependencies {
            config.set_str(ConfigKey::ModulesScope, S!("dependencies"));
        }
        odoo.file_mgr.remove_workspace_folder(S!("test_addons_path"), FileMgr::pathname2uri(&test_addons.sanitize()));
        odoo.file_mgr.add_workspace_folder(S!("keys_addons"), FileMgr::pathname2uri(&self.root.sanitize()));
        (odoo, config)
    }

    pub fn session<'a>(&self, odoo: &'a mut SyncOdoo, config: ConfigEntry) -> (SessionInfo<'a>, Receiver<ThreadMessage>) {
        let (session, events) = match &self.typescript {
            Some(_) => common::create_init_session_with_typescript(odoo, config),
            None => (common::create_init_session(odoo, config), crossbeam_channel::unbounded::<ThreadMessage>().1),
        };
        assert_eq!(session.sync_odoo.version.major, self.major, "ODOO_VERSION and the Odoo of COMMUNITY_PATH differ");
        if self.typescript.is_some() {
            assert!(session.sync_odoo.tsserver_bridge.is_some(), "TypeScript did not start with TYPESCRIPT_COMMAND");
        }
        (session, events)
    }
}

pub fn loaded(session: &SessionInfo, name: &str) -> bool {
    let addons = session.sync_odoo.addons_namespace().expect("odoo/addons namespace should exist");
    SyncOdoo::is_module_loaded(session, addons, name)
}

// — places —

/// The range between the two `|` of `snippet`, whose text without them occurs once in the current text of `doc`
pub fn span(doc: &Doc, snippet: &str) -> Range {
    let parts: Vec<&str> = snippet.split('|').collect();
    assert_eq!(parts.len(), 3, "{snippet:?} needs two `|`");
    let needle = parts.concat();
    let text = doc.text();
    let mut found = text.match_indices(&needle);
    let (start, _) = found.next().unwrap_or_else(|| panic!("{needle:?} not found in {}", doc.path));
    assert!(found.next().is_none(), "{needle:?} occurs more than once in {}", doc.path);
    let begin = start + parts[0].len();
    Range::new(position_of_offset(text, begin), position_of_offset(text, begin + parts[1].len()))
}

/// `(path, range)` of the text between the two `|`
pub fn site(doc: &Doc, snippet: &str) -> (String, Range) {
    (doc.path.clone(), span(doc, snippet))
}

/// A position inside the range, not at its ends
pub fn inside(range: Range) -> Position {
    assert_eq!(range.start.line, range.end.line);
    Position::new(range.start.line, range.start.character + (range.end.character - range.start.character) / 2)
}

/// A cursor inside the text between the two `|`
pub fn cursor(doc: &Doc, snippet: &str) -> Position {
    inside(span(doc, snippet))
}

fn params(doc: &Doc, position: Position) -> TextDocumentPositionParams {
    TextDocumentPositionParams { text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&doc.path) }, position }
}

// — requests with ranges —

/// `(path, range)` of each definition target, in the order the server answers
pub fn defs(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<(String, Range)> {
    let response = Odoo::handle_goto_definition(session, GotoDefinitionParams {
        text_document_position_params: params(doc, position),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).ok().flatten();
    let targets: Vec<(lsp_types::Uri, Range)> = match response {
        None => vec![],
        Some(GotoDefinitionResponse::Scalar(l)) => vec![(l.uri, l.range)],
        Some(GotoDefinitionResponse::Array(ls)) => ls.into_iter().map(|l| (l.uri, l.range)).collect(),
        Some(GotoDefinitionResponse::Link(ls)) => ls.into_iter().map(|l| (l.target_uri, l.target_selection_range)).collect(),
    };
    targets.into_iter().map(|(uri, range)| (FileMgr::uri2pathname(uri.as_str()), range)).collect()
}

/// `(path, range)` of each reference, sorted
pub fn refs(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<(String, Range)> {
    let locations = Odoo::handle_references(session, ReferenceParams {
        text_document_position: params(doc, position),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
        context: ReferenceContext { include_declaration: true },
    }).ok().flatten().unwrap_or_default();
    let mut found: Vec<(String, Range)> = locations.into_iter().map(|l| (FileMgr::uri2pathname(l.uri.as_str()), l.range)).collect();
    found.sort_by_key(|(path, r)| (path.clone(), r.start.line, r.start.character));
    found
}

/// The document highlight at `position`: ranges of the file only
pub fn highlights(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<Range> {
    let found = odoo_ls_server::features::document_highlight::DocumentHighlightFeature::get(session, lsp_types::DocumentHighlightParams {
        text_document_position_params: params(doc, position),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    }).unwrap_or_default();
    let mut ranges: Vec<Range> = found.into_iter().map(|h| h.range).collect();
    ranges.sort_by_key(|r| (r.start.line, r.start.character));
    ranges
}

pub struct Offered {
    pub label: String,
    pub edit: Option<(Range, String)>,
    pub sort: String,
}

pub fn offered(session: &mut SessionInfo, doc: &Doc, position: Position) -> Vec<Offered> {
    let response = Odoo::handle_autocomplete(session, CompletionParams {
        text_document_position: params(doc, position),
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
        context: None,
    }).ok().flatten();
    let items: Vec<CompletionItem> = match response {
        None => vec![],
        Some(CompletionResponse::Array(items)) => items,
        Some(CompletionResponse::List(list)) => list.items,
    };
    items.into_iter().map(|item| Offered {
        edit: match &item.text_edit {
            Some(CompletionTextEdit::Edit(edit)) => Some((edit.range, edit.new_text.clone())),
            _ => None,
        },
        sort: item.sort_text.clone().unwrap_or_else(|| item.label.clone()),
        label: item.label,
    }).collect()
}

pub fn labels(items: &[Offered]) -> Vec<&str> {
    items.iter().map(|i| i.label.as_str()).collect()
}

// — assertions —

#[track_caller]
pub fn expect_defs(session: &mut SessionInfo, doc: &Doc, position: Position, expected: &[(String, Range)]) {
    let found = defs(session, doc, position);
    assert_eq!(found, expected, "definitions at {position:?} of {}", doc.path);
}

/// The server answers nothing at `position`: no definition, no hover
#[track_caller]
pub fn expect_nothing(session: &mut SessionInfo, doc: &Doc, position: Position) {
    let found = defs(session, doc, position);
    assert!(found.is_empty(), "definitions at {position:?} of {}: {found:?}, expected none", doc.path);
    let hover = hover_at(session, doc, position);
    assert!(hover.is_none(), "hover at {position:?} of {}: {hover:?}, expected none", doc.path);
}

/// The hover holds every word of `words`
#[track_caller]
pub fn expect_hover_words(session: &mut SessionInfo, doc: &Doc, position: Position, words: &[&str]) {
    let hover = hover_at(session, doc, position);
    let Some(text) = hover else { panic!("no hover at {position:?} of {}", doc.path) };
    let missing: Vec<&&str> = words.iter().filter(|w| !text.contains(**w)).collect();
    assert!(missing.is_empty(), "hover at {position:?} of {} lacks {missing:?}: {text:?}", doc.path);
}

#[track_caller]
pub fn expect_refs(session: &mut SessionInfo, doc: &Doc, position: Position, expected: &[(String, Range)]) {
    let mut expected = expected.to_vec();
    expected.sort_by_key(|(path, r)| (path.clone(), r.start.line, r.start.character));
    let found = refs(session, doc, position);
    let missing: Vec<&(String, Range)> = expected.iter().filter(|e| !found.contains(e)).collect();
    let extra: Vec<&(String, Range)> = found.iter().filter(|f| !expected.contains(f)).collect();
    assert!(
        missing.is_empty() && extra.is_empty() && found.len() == expected.len(),
        "references at {position:?} of {}:\n  missing {}\n  unexpected {}",
        doc.path, show_sites(&missing), show_sites(&extra),
    );
}

fn show_sites(sites: &[&(String, Range)]) -> String {
    let shown: Vec<String> = sites.iter().map(|(p, r)| {
        let name = p.rsplit('/').next().unwrap_or(p);
        format!("{name}:{}:{}-{}", r.start.line, r.start.character, r.end.character)
    }).collect();
    format!("{shown:?}")
}

/// The keys of the web module of Odoo, which the fixture does not write: `(path, range of the key)` of the
/// `registry.category(..).add("key"` line of the first of `files` (relative to `addons/web/static/src`) that holds it
pub fn web_site(files: &[&str], needle: &str) -> (String, Range) {
    let community = std::env::var("COMMUNITY_PATH").expect("COMMUNITY_PATH");
    for file in files {
        let path = Path::new(&community).join("addons/web/static/src").join(file);
        let Ok(text) = fs::read_to_string(&path) else { continue };
        if let Some(offset) = text.find(needle) {
            let key = needle.find('"').map(|q| q + 1).unwrap();
            let start = offset + key;
            let length = needle[key..].find('"').unwrap();
            return (path.sanitize(), Range::new(position_of_offset(&text, start), position_of_offset(&text, start + length)));
        }
    }
    panic!("{needle:?} not found in {files:?} of web");
}

/// A case of a test: a function of the session and the world
pub type Case<W> = fn(&mut SessionInfo, &mut W);
