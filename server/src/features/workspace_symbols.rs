use std::path::Path;

use lsp_server::{ErrorCode, ResponseError};
use tracing::debug;
use lsp_types::{Location, Position, Range, SymbolKind, WorkspaceLocation, WorkspaceSymbol, WorkspaceSymbolResponse};

use crate::core::odoo::SyncOdoo;
use ruff_text_size::{TextRange, TextSize};

use crate::{S, constants::{COMPREHENSION_NAME, LAMBDA_NAME, SymType}, core::{entry_point::EntryPointType, file_mgr::{Ast, FileMgr}, symbols::{storage::{SymbolTable, XmlDataParent}, symbol_keys::{SourceFileKey, SymbolKey, XmlTemplateKey}}}, threads::SessionInfo, utils::{HashSet, PathSanitizer, string_fuzzy_contains}};

/// The prefix OWL template names are offered under, mirroring the `xmlid.` one already used for
/// XML ids. It keeps a template distinguishable from the component class of the same name, and
/// lets `template.` alone narrow the picker to templates.
const TEMPLATE_PREFIX: &str = "template.";

/// The most symbols one request returns: clients show far fewer, and each costs a URI and a range on the wire.
pub const MAX_RESULTS: usize = 1000;

/// The query as `match_rank` wants it: lower case, without the `"` that surround a model name.
fn prepare_query(query: &str) -> String {
    query.to_ascii_lowercase().trim_matches('"').to_string()
}

/// Whether `c`, after `prev` and before `next`, begins a word of a name: the first letter or digit of it, one after a
/// character that is no letter or digit (`.`, `_`, `"`), a capital after a lower case letter or a digit
/// (`ResPartner`), a capital before a lower case letter after a capital (`HTMLParser`: `HTML`, `Parser`).
fn begins_word(prev: Option<char>, c: char, next: Option<char>) -> bool {
    match prev {
        None => true,
        Some(p) => !p.is_alphanumeric()
            || (c.is_uppercase() && (p.is_lowercase() || p.is_numeric() || (p.is_uppercase() && next.is_some_and(char::is_lowercase)))),
    }
}

/// Whether the first letters of the words of `name` start with `query` (lower case, at least 2 letters): `rp` for
/// `ResPartner`, `res.partner` and `res_partner`. No copy of the name is made.
fn initials_start_with(name: &str, query: &str) -> bool {
    let mut wanted = query.chars();
    let mut want = wanted.next();
    let mut prev = None;
    let mut chars = name.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_alphanumeric() && begins_word(prev, c, chars.peek().copied()) {
            if Some(c.to_ascii_lowercase()) != want {
                return false;
            }
            want = wanted.next();
            if want.is_none() {
                return true;
            }
        }
        prev = Some(c);
    }
    false
}

/// `haystack` contains `needle` (lower case, not empty), the ASCII case of the haystack not counting.
fn contains_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    let (first, rest) = (needle[0], &needle[1..]);
    haystack.len() >= needle.len()
        && (0..=haystack.len() - needle.len()).any(|i| haystack[i].to_ascii_lowercase() == first && haystack[i + 1..i + needle.len()].eq_ignore_ascii_case(rest))
}

/// How well `name` matches a prepared query, lower is better: the same name, a prefix, the initials of its words, a
/// substring, scattered letters (the only kind `string_fuzzy_contains` needs). The case and the `"` around a model
/// name, in the name or in the query, do not count. The name is compared as it is, without a lower case copy: its
/// word boundaries are in its capitals.
fn match_rank(name: &str, query: &str) -> u8 {
    let name = name.trim_matches('"');
    let (n, q) = (name.as_bytes(), query.as_bytes());
    if name.eq_ignore_ascii_case(query) {
        0
    } else if n.len() >= q.len() && n[..q.len()].eq_ignore_ascii_case(q) {
        1
    } else if q.len() >= 2 && initials_start_with(name, query) {
        2
    } else if contains_ignore_case(n, q) {
        3
    } else {
        4
    }
}

fn cancelled() -> ResponseError {
    ResponseError {
        code: ErrorCode::RequestCanceled as i32,
        message: S!("Workspace Symbol request cancelled"),
        data: None,
    }
}

/// A match whose range is not yet a line and a column: that needs the text of its file, which is read back from disk
/// when the cache has evicted it, so it is done only for the symbols that are returned.
enum Found {
    At { kind: SymbolKind, name: String, path: String, container: Option<String>, range: Option<TextRange> },
    Ready(WorkspaceSymbol),
}

/// The best `limit` matches of a query, best first; equal matches stay in the order they were found.
///
/// A query that matches nearly everything (an empty one, or a single letter) would otherwise return every symbol of
/// every loaded module (37 MB for the 145 000 symbols of Odoo 18) and read the text of nearly every file.
struct Matches {
    query: String,
    limit: usize,
    /// One list per rank and per owner: `by_rank[2 * rank]` for the symbols of a workspace folder, `by_rank[2 * rank + 1]`
    /// for the others.
    by_rank: [Vec<Found>; 10],
    /// The workspace folders, as paths ending without a `/`, prepared once per request.
    own_folders: Vec<String>,
    total: usize,
    /// The client resolves the ranges itself (`workspaceSymbol.resolveSupport`): no file has to be known here.
    ranges_resolved_by_client: bool,
}

impl Matches {
    fn new(query: &str, limit: usize, ranges_resolved_by_client: bool) -> Self {
        Self { query: prepare_query(query), limit, by_rank: Default::default(), own_folders: vec![], total: 0, ranges_resolved_by_client }
    }

    /// Whether a match of this list can still be among the best `limit`: the ones found so far in the same or a better
    /// list (a better rank, or the same one and owned when this one is not) already fill them or not.
    fn has_room(&self, list: usize) -> bool {
        self.by_rank[..=list].iter().map(Vec::len).sum::<usize>() < self.limit
    }

    /// Whether the file is in a workspace folder: compared as strings, with a `/` boundary (`/a/b` does not own
    /// `/a/bc`). Paths are sanitized to `/` everywhere in the server.
    fn is_own(&self, path: &str) -> bool {
        self.own_folders.iter().any(|folder| path.starts_with(folder.as_str()) && (path.len() == folder.len() || path.as_bytes()[folder.len()] == b'/'))
    }

    fn push(&mut self, name: &str, path: &str, found: impl FnOnce() -> Found) {
        self.total += 1;
        let list = 2 * match_rank(name, &self.query) as usize;
        // the owned list is never behind the other: no room there is no room anywhere, and the path need not be read
        if !self.has_room(list) {
            return;
        }
        if self.is_own(path) {
            self.by_rank[list].push(found());
        } else if self.has_room(list + 1) {
            self.by_rank[list + 1].push(found());
        }
    }

    /// A symbol of a file, unless its position cannot be given: the file is unknown (or there is no range) and the
    /// client does not resolve ranges itself.
    fn push_at(&mut self, session: &mut SessionInfo, kind: SymbolKind, name: &str, path: &str, container: Option<String>, range: Option<TextRange>) {
        if !self.ranges_resolved_by_client && (range.is_none() || session.file_mgr().get_file_info(path).is_none()) {
            return;
        }
        self.push(name, path, || Found::At { kind, name: name.to_string(), path: path.to_string(), container, range });
    }

    fn push_ready(&mut self, symbol: WorkspaceSymbol, path: &str) {
        let name = symbol.name.clone();
        self.push(&name, path, || Found::Ready(symbol));
    }

    /// The kept matches, best first.
    fn ordered(self) -> impl Iterator<Item = Found> {
        self.by_rank.into_iter().flatten()
    }

    /// The symbols to return.
    fn finish(self, session: &mut SessionInfo, can_resolve_location_range: bool) -> Vec<WorkspaceSymbol> {
        let limit = self.limit;
        if self.total > limit {
            debug!("Workspace Symbol: {} symbols match '{}', the best {limit} are returned", self.total, self.query);
        }
        let mut symbols = Vec::with_capacity(limit.min(self.total));
        for found in self.ordered() {
            if symbols.len() == limit {
                break;
            }
            match found {
                Found::Ready(symbol) => symbols.push(symbol),
                Found::At { kind, name, path, container, range } => symbols.extend(WorkspaceSymbolFeature::to_workspace_symbol(
                    session, kind, name, &path, container, range, can_resolve_location_range)),
            }
        }
        symbols
    }
}

pub struct WorkspaceSymbolFeature;

impl WorkspaceSymbolFeature {

    pub fn get_workspace_symbols(session: &mut SessionInfo<'_>, query: String) -> Result<Option<WorkspaceSymbolResponse>, ResponseError> {
        let mut can_resolve_location_range = false;
        if let Some(cap_workspace) = session.sync_odoo.capabilities.workspace.as_ref()
            && let Some(workspace_symb) = cap_workspace.symbol.as_ref()
                && let Some(resolve_support) = workspace_symb.resolve_support.as_ref() {
                    for resolvable_property in &resolve_support.properties {
                        if resolvable_property == "location.range" {
                            can_resolve_location_range = true;
                            break;
                        }
                    }
                }
        let mut matches = Matches::new(&query, MAX_RESULTS, can_resolve_location_range);
        matches.own_folders = session.file_mgr().get_processed_workspace_folders().into_iter()
            .map(|(_, folder)| folder.trim_end_matches('/').to_string()).collect();
        // a folder opened through a symlink also owns the files under its real path
        let real_folders = matches.own_folders.iter()
            .filter_map(|folder| std::fs::canonicalize(folder).ok())
            .map(|real| real.sanitize().trim_end_matches('/').to_string())
            .filter(|real| !matches.own_folders.contains(real)).collect::<Vec<_>>();
        matches.own_folders.extend(real_folders);
        let mut visited_roots = HashSet::default();
        let entries = session.sync_odoo.entry_point_mgr.iter_all().collect::<Vec<_>>();
        for entry in entries {
            if session.ep_mgr()[entry].typ() == EntryPointType::BUILTIN || session.ep_mgr()[entry].typ() == EntryPointType::PUBLIC { //We don't want to search in builtins
                continue;
            }
            let root = session.ep_mgr()[entry].root();
            if !visited_roots.insert(root) {
                continue;
            }
            if WorkspaceSymbolFeature::browse_symbol(session, root.into(), &query, None, None, &mut matches) {
                return Err(cancelled());
            }
        }
        if WorkspaceSymbolFeature::browse_js_decls(session, &query, &mut matches) {
            return Err(cancelled());
        }
        WorkspaceSymbolFeature::browse_owl_templates(session, &query, &mut matches);
        WorkspaceSymbolFeature::browse_registry_keys(session, &query, &mut matches);
        WorkspaceSymbolFeature::browse_unloaded_models(session, &query, &mut matches);
        Ok(Some(WorkspaceSymbolResponse::Nested(matches.finish(session, can_resolve_location_range))))
    }

    /**
     * modules_scope = "dependencies": the models of the modules that are not loaded, from the
     * module index. Opening one loads its module (see `handle_did_open`).
     */
    fn browse_unloaded_models(session: &mut SessionInfo, query: &str, results: &mut Matches) {
        let Some(addons) = session.sync_odoo.addons_namespace() else { return };
        let Some(index) = session.sync_odoo.module_index.as_ref() else { return };
        for entry in index.iter() {
            if entry.models.is_empty() || SyncOdoo::is_module_loaded(session, addons, &entry.name) {
                continue;
            }
            for model in entry.models.iter() {
                let model_name = S!("\"") + &model.name + "\"";
                if !string_fuzzy_contains(&model_name, query) {
                    continue;
                }
                let position = Position::new(model.line, 0);
                let file = Path::new(&model.file).sanitize_cow();
                results.push_ready(WorkspaceSymbol {
                    name: model_name,
                    kind: SymbolKind::CLASS,
                    tags: None,
                    container_name: Some(format!("{} (module not loaded)", entry.name)),
                    location: lsp_types::OneOf::Left(Location::new(FileMgr::pathname2uri(&model.file), Range::new(position, position))),
                    data: None,
                }, &file);
            }
        }
    }

    /**
     * JS declarations, collected by the OXC walk in `js_arch_builder` and held per file on its
     * `JsAst`. Unlike the Python symbols above these are not arena symbols, so they are matched
     * by a flat scan — the same shape as `browse_symbol`, which also has no index.
     *
     * Return true if the request has been cancelled and the cancellation should be propagated
     */
    fn browse_js_decls(session: &mut SessionInfo, query: &str, results: &mut Matches) -> bool {
        let file_mgr = session.file_mgr();
        // Matches are collected first: the session is needed back to push them.
        let mut matches = vec![];
        {
            for file_info in file_mgr.iter_file_keys() {
                let file_info = &session.file_mgr()[*file_info];
                let file_info_ast = &file_info.file_info_ast;
                let Ast::JsAst(js_ast) = &file_info_ast.ast else {
                    continue;
                };
                if js_ast.js_decls.is_empty() {
                    continue;
                }
                if session.sync_odoo.is_request_cancelled() {
                    return true;
                }
                for decl in js_ast.js_decls.iter().filter(|decl| string_fuzzy_contains(&decl.name, query)) {
                    matches.push((file_info.uri.clone(), decl.clone()));
                }
            }
        }
        for (path, decl) in matches {
            let container = decl.container.as_ref().map(|container| container.to_string());
            results.push_at(session, decl.kind, &decl.name, &path, container, Some(decl.range));
        }
        false
    }

    /**
     * OWL template names (`<t t-name="web.ListRenderer">`). `js_templates` is already the
     * registry of them, keyed by name. `browse_symbol` cannot reach them: it browses XML data
     * through `Module.xml_ids`, and a `t-name` registers no xml id.
     */
    fn browse_owl_templates(session: &mut SessionInfo, query: &str, results: &mut Matches) {
        let mut matches: Vec<(String, XmlTemplateKey)> = vec![];
        for (t_name, templates) in session.sync_odoo.js_templates.iter() {
            let name = S!(TEMPLATE_PREFIX) + t_name;
            if !string_fuzzy_contains(&name, query) {
                continue;
            }
            matches.extend(templates.iter_valid(session.st()).map(|template| (name.clone(), template)));
        }
        for (name, template) in matches {
            let XmlDataParent::XmlFile(xml_file) = session.st()[template].parent() else {
                continue;
            };
            let path = session.st()[xml_file].path.clone();
            let container = session.st()[xml_file].name.to_string();
            let range = session.st()[template].range;
            let kind = SymbolTable::get_lsp_symbol_kind(SymbolKey::XmlTemplate(template));
            results.push_at(session, kind, &name, &path, Some(container), Some(range));
        }
    }

    /**
     * The keys that the loaded JS files register in the registries (`registry.category("fields").add("char", ..)`): the
     * symbol is the key, its container the category. The files of `static/tests` are left out, and no module that is not
     * loaded is read.
     */
    fn browse_registry_keys(session: &mut SessionInfo, query: &str, results: &mut Matches) {
        let mut matches: Vec<(String, String, String, ruff_text_size::TextRange)> = vec![];
        for found in session.sync_odoo.js_registry.all_adds() {
            if crate::core::js_registry::is_test_path(found.path) || found.record.key.is_empty() || !string_fuzzy_contains(&found.record.key, query) {
                continue;
            }
            let Some(category) = session.sync_odoo.js_registry.category_path(session, found.path, &found.record.category) else { continue };
            matches.push((found.record.key.to_string(), category.replace(crate::core::js_registry::SEP, "/"), found.path.to_string(), found.record.range));
        }
        for (name, category, path, range) in matches {
            results.push_at(session, SymbolKind::KEY, &name, &path, Some(category), Some(range));
        }
    }

    /**
     * Return true if the request has been cancelled and the cancellation should be propagated
     */
    fn browse_symbol(session: &mut SessionInfo, symbol: SymbolKey, query: &str, parent: Option<String>, parent_path: Option<&String>, results: &mut Matches) -> bool {
        if symbol.typ() == SymType::VARIABLE {
            return false;
        }
        // the scopes of the lambdas and comprehensions are no symbols of the code
        if matches!(symbol, SymbolKey::Function(_)) && matches!(session.st().name(symbol).as_str(), LAMBDA_NAME | COMPREHENSION_NAME) {
            return false;
        }
        if symbol.typ() == SymType::FILE { //to avoid too many locks
            if session.sync_odoo.is_request_cancelled() {
                return true;
            }
        }
        let container_name = parent.clone();
        let path = session.st().paths(symbol);
        let path = if path.len() == 1 {
            Some(&path[0])
        } else if path.is_empty(){
            parent_path
        } else {
            None
        };
        if let Some(path) = path
        && session.st().has_range(symbol) {
            //Test if symbol should be returned
            if string_fuzzy_contains(session.st().name(symbol), query) {
                let name = session.st().name(symbol).to_string();
                let range = session.st().range(symbol);
                let kind = SymbolTable::get_lsp_symbol_kind(symbol);
                results.push_at(session, kind, &name, path, container_name.clone(), Some(range));
            }
            //Test if symbol is a model
            if let SymbolKey::Class(class_key) = symbol && let Some(model_data) = session.st()[class_key]._model.as_ref() {
                let model_name = S!("\"") + &model_data.name + "\"";
                let range = session.st().range(symbol);
                if string_fuzzy_contains(&model_name, query) {
                    let kind = SymbolTable::get_lsp_symbol_kind(symbol);
                    results.push_at(session, kind, &model_name, path, container_name.clone(), Some(range));
                }
            }
        }
        if let SymbolKey::Module(module_key) = symbol {
            let mut res_to_add = vec![];
            for (xml_id_name, data_set) in session.st()[module_key].xml_ids.iter() {
                let xml_name = S!("xmlid.") + xml_id_name;
                if string_fuzzy_contains(&xml_name, query) {
                    for data in data_set.iter_valid(session.st()) {
                        let xml_file_symbol = session.st().get_file(data.into());
                        if let Some(SourceFileKey::XmlFile(xml_file_key)) = xml_file_symbol {
                            let xml_file = &session.st()[xml_file_key];
                            let name = xml_file.name.to_string();
                            let path = xml_file.path.clone();
                            let data_range = session.st().range(data.into());
                            res_to_add.push((xml_file_key, xml_name.clone(), path, name, data_range));
                        }
                    }
                }
            }
            for (xml_file_key, xml_name, path, name, text_range) in res_to_add {
                let kind = SymbolTable::get_lsp_symbol_kind(xml_file_key.into());
                results.push_at(session, kind, &xml_name, &path, Some(name), Some(text_range));
            }
        }
        for sym in session.st().all_symbols(symbol) {
            if WorkspaceSymbolFeature::browse_symbol(session, sym, query, Some(session.st().name(symbol).to_string()), path, results) {
                return true;
            }
        }
        false
    }

    /// The symbol as the client gets it, or `None` if the file of the symbol is not known (without the range
    /// resolved later by the client, the range is needed at once).
    fn to_workspace_symbol(session: &mut SessionInfo, kind: SymbolKind, name: String, path: &str, container_name: Option<String>, range: Option<TextRange>, can_resolve_location_range: bool) -> Option<WorkspaceSymbol> {
        let location = if can_resolve_location_range {
            lsp_types::OneOf::Right(WorkspaceLocation {
                uri: FileMgr::pathname2uri(path)
            })
        } else {
            let file_info = session.file_mgr().get_file_info(path);
            let range = range?;
            let file_info = file_info?;
            lsp_types::OneOf::Left(Location::new(
                FileMgr::pathname2uri(path),
                session.file_mgr()[file_info].text_range_to_range(range, session.sync_odoo.encoding)
            ))
        };
        let data = if can_resolve_location_range
        && let Some(range) = range {
            Some(lsp_types::LSPAny::Array(vec![
                lsp_types::LSPAny::Number(serde_json::Number::from(range.start().to_u32())),
                lsp_types::LSPAny::Number(serde_json::Number::from(range.end().to_u32())),
            ]))
        } else {
            None
        };
        Some(WorkspaceSymbol {
            name,
            kind,
            tags: None,
            container_name,
            location,
            data,
        })
    }

    pub fn resolve_workspace_symbol(session: &mut SessionInfo<'_>, symbol: &WorkspaceSymbol) -> Result<WorkspaceSymbol, ResponseError> {
        let mut resolved_symbol = symbol.clone();
        let location = match &symbol.location {
            lsp_types::OneOf::Left(_) => None,
            lsp_types::OneOf::Right(wl) => Some(wl.clone()),
        };
        if let Some(location) = location {
            let uri = FileMgr::uri2pathname(location.uri.as_str());
            let file_info = session.file_mgr().get_file_info(&uri);
            if let Some(file_info) = file_info {
                if let Some(data) = symbol.data.as_ref() {
                    if data.is_array() {
                        let arr = data.as_array().unwrap();
                        if arr.len() == 2 {
                            let start_u32 = arr[0].as_u64().unwrap() as u32;
                            let end_u32 = arr[1].as_u64().unwrap() as u32;
                            let range = session.file_mgr()[file_info].try_text_range_to_range(
                                TextRange::new(TextSize::new(start_u32), TextSize::new(end_u32)),
                                session.sync_odoo.encoding);
                            if let Some(range) = range {
                                resolved_symbol.location = lsp_types::OneOf::Left(Location::new(
                                    location.uri.clone(),
                                    range,
                                ));
                            } else {
                                return Err(ResponseError {
                                    code: ErrorCode::ContentModified as i32, message: S!("Unable to resolve Workspace Symbol - File content modified"), data: None
                                })
                            }
                            Ok(resolved_symbol)
                        } else {
                            Err(ResponseError { code: ErrorCode::InternalError as i32, message: S!("Unable to resolve Workspace Symbol - Invalid data to resolve range"), data: None })
                        }
                    } else {
                        Err(ResponseError { code: ErrorCode::InternalError as i32, message: S!("Unable to resolve Workspace Symbol - Invalid data to resolve range"), data: None })
                    }
                } else {
                    Err(ResponseError { code: ErrorCode::InternalError as i32, message: S!("Unable to resolve Workspace Symbol - No data to resolve range"), data: None })
                }
            } else {
                Err(ResponseError { code: ErrorCode::InternalError as i32, message: S!("Unable to resolve Workspace Symbol - No file info"), data: None })
            }
        } else {
            Err(ResponseError { code: ErrorCode::InternalError as i32, message: S!("Unable to resolve Workspace Symbol - no provided location to resolve"), data: None })
        }
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn symbol(name: &str) -> WorkspaceSymbol {
        WorkspaceSymbol {
            name: name.to_string(),
            kind: SymbolKind::CLASS,
            tags: None,
            container_name: None,
            location: lsp_types::OneOf::Left(Location::new(
                FileMgr::pathname2uri("/x.py"),
                Range::new(Position::new(0, 0), Position::new(0, 0)),
            )),
            data: None,
        }
    }

    fn rank(name: &str, query: &str) -> u8 {
        match_rank(name, &prepare_query(query))
    }

    #[test]
    fn rank_prefers_closer_matches() {
        assert_eq!(rank("Partner", "partner"), 0);
        assert_eq!(rank("\"res.partner\"", "res.partner"), 0);
        assert_eq!(rank("PartnerWizard", "partner"), 1);
        assert_eq!(rank("\"res.partner.bank\"", "res.partner"), 1);
        assert_eq!(rank("ResPartner", "partner"), 3);
        assert_eq!(rank("pa_rt_ner", "partner"), 4);
        assert_eq!(rank("anything", ""), 1);
    }

    #[test]
    fn rank_ignores_the_quotes_of_the_query() {
        assert_eq!(rank("\"res.partner\"", "\"res.partner\""), 0);
        assert_eq!(rank("\"res.partner\"", "\"res.p"), 1);
        assert_eq!(rank("\"res.partner.bank\"", "\"res.partner\""), 1);
    }

    #[test]
    fn rank_of_initials_follows_the_word_starts_of_the_original_name() {
        // the same words in a class, a model, a technical name, with digits and with an acronym
        for name in ["ResPartner", "\"res.partner\"", "res_partner", "Res2Partner", "RESPartner", "ResPartnerBank"] {
            assert_eq!(rank(name, "rp"), 2, "{name}");
        }
        assert_eq!(rank("HTMLParser", "hp"), 2);
        assert_eq!(rank("HTMLParser", "html"), 1);
        assert_eq!(rank("HTMLParser", "hmlp"), 4);
        // the quotes of a model name are no word, a technical prefix is
        assert_eq!(rank("\"res.partner\"", "\"rp"), 2);
        assert_eq!(rank("xmlid.base.res_partner", "xbrp"), 2);
        assert_eq!(rank("template.web.ListRenderer", "twlr"), 2);
        // no word starts inside a word of one case, nor on a capital that follows a capital
        assert_eq!(rank("respartner", "rp"), 4);
        assert_eq!(rank("RESPARTNER", "sp"), 3);
        assert_eq!(rank("ResPartner", "sp"), 3);
        assert_eq!(rank("ResPartner", "rpx"), 4);
        // initials start the name: `rb` skips the first word
        assert_eq!(rank("ResPartnerBank", "rb"), 3);
        assert_eq!(rank("ResPartnerBank", "rpb"), 2);
        // one letter is a prefix, not initials
        assert_eq!(rank("ResPartner", "r"), 1);
        assert_eq!(rank("AResPartner", "r"), 3);
        // a name that is not ASCII keeps its case outside ASCII
        assert_eq!(rank("ÉcoPartner", "ép"), 4);
        assert_eq!(rank("ÉcoPartner", "Éc"), 1);
    }

    fn best(names: &[&str], query: &str, limit: usize) -> Vec<String> {
        let mut matches = Matches::new(query, limit, true);
        for name in names {
            matches.push_ready(symbol(name), "/x.py");
        }
        matches
            .ordered()
            .take(limit)
            .map(|found| match found {
                Found::Ready(symbol) => symbol.name,
                Found::At { name, .. } => name,
            })
            .collect()
    }

    #[test]
    fn matches_come_best_first_and_keep_found_order_among_equals() {
        let names = ["xPartnerB", "p_a_r_t_n_e_r", "PartnerA", "partner", "xPartnerA", "PartnerB"];
        assert_eq!(
            best(&names, "partner", 100),
            ["partner", "PartnerA", "PartnerB", "p_a_r_t_n_e_r", "xPartnerB", "xPartnerA"]
        );
    }

    #[test]
    fn matches_cut_the_worst_ones() {
        let names = ["p_a_r_t_n_e_r", "xPartner", "Partner2", "partner"];
        assert_eq!(best(&names, "partner", 3), ["partner", "Partner2", "p_a_r_t_n_e_r"]);
    }

    #[test]
    fn matches_found_after_a_full_rank_are_not_kept() {
        let mut matches = Matches::new("p", 2, true);
        for name in ["pa", "pb", "pc", "xp", "p"] {
            matches.push_ready(symbol(name), "/x.py");
        }
        // `pc` and `xp` could not make the best two once `pa` and `pb` (same or better rank) were kept
        let kept: Vec<usize> = matches.by_rank.iter().map(Vec::len).collect();
        assert_eq!(kept, [0, 1, 0, 2, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn an_own_match_found_late_pushes_out_a_foreign_one_of_the_same_rank_only() {
        let mut matches = Matches::new("p", 2, true);
        matches.own_folders = vec![S!("/ws")];
        // foreign prefixes fill the limit, then an own prefix, an own substring and a foreign exact name come
        matches.push_ready(symbol("pa"), "/lib/a.py");
        matches.push_ready(symbol("pb"), "/lib/b.py");
        matches.push_ready(symbol("pc"), "/ws/c.py");
        matches.push_ready(symbol("xp"), "/ws/d.py");
        matches.push_ready(symbol("p"), "/lib/e.py");
        let kept: Vec<usize> = matches.by_rank.iter().map(Vec::len).collect();
        assert_eq!(kept, [0, 1, 1, 2, 0, 0, 0, 0, 0, 0]);
        let names: Vec<String> = matches.ordered().map(|found| match found { Found::Ready(symbol) => symbol.name, Found::At { name, .. } => name }).collect();
        assert_eq!(names, ["p", "pc", "pa", "pb"]);
    }

    #[test]
    fn a_folder_owns_its_files_up_to_a_slash() {
        let mut matches = Matches::new("", 10, true);
        matches.own_folders = vec![S!("/a/b")];
        assert!(matches.is_own("/a/b/c.py"));
        assert!(matches.is_own("/a/b"));
        assert!(!matches.is_own("/a/bc/c.py"));
        assert!(!matches.is_own("/a"));
    }
}
