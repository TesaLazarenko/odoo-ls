//! Names in the strings of `orm` calls (docs/work/js-impl/DESIGN-FG.md, F-8): the model of `this.orm.call("model", "method")`, the method of
//! `call`, the fields of `read("model", ids, ["field"])` and `searchRead`, the keys of the values of `write` and `create`.
//!
//! The text of the file is read by a small scanner (strings, comments and brackets), not by a parser: a string that is not closed yet
//! does not parse, and completion has to work in it. A model that is not a literal, a receiver that is no `orm`, an argument that is not
//! the one: no answer, so the request goes on to TypeScript.

use std::ops::Range as StdRange;
use std::path::Path;

use lsp_types::{CompletionItem, CompletionItemKind, CompletionList, CompletionTextEdit, GotoDefinitionResponse, Hover, HoverContents, Location, MarkupContent, MarkupKind, TextEdit};

use crate::constants::OYarn;
use crate::core::evaluation::Evaluation;
use crate::core::file_mgr::{FileInfoKey, FileMgr};
use crate::core::js_module_scope::owner_of_path;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SymbolKey};
use crate::core::symbols::SymbolTable;
use crate::features::completion::add_model_attributes;
use crate::features::features_utils;
use crate::features::goto_utils::{GotoSource, GotoSourceType, GotoUtils};
use crate::features::owl_virtual::byte_range_to_lsp_range;
use crate::threads::SessionInfo;
use crate::utils::PathSanitizer;

/// The methods of the service `orm` whose first argument is a model
const ORM_METHODS: [&str; 14] = [
    "call", "read", "searchRead", "create", "write", "unlink", "search", "searchCount", "readGroup", "webRead", "webSearchRead", "nameSearch",
    "webSave", "formattedReadGroup",
];

/// The names a receiver of an `orm` call ends with (`.cache(..)` between the service and the method: from Odoo 19)
const ORM_RECEIVERS: [&str; 3] = ["orm", "ormService", "_orm"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrmKind {
    Model,
    Method,
    /// A field in the list of `read` and `searchRead`
    Field,
    /// A key of the values of `write` and `create`
    Key,
}

/// A name of an `orm` call that a file holds
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrmSite {
    pub kind: OrmKind,
    /// The model named by the first argument (for every kind but `Model`)
    pub model: Option<String>,
    /// The text of the name, in bytes, without quotes. A name that is not closed ends at the cursor.
    pub range: StdRange<usize>,
    /// The name has its closing quote (or is an identifier)
    pub closed: bool,
}

#[derive(Debug)]
struct Frame {
    open: u8,
    open_at: usize,
    commas: Vec<usize>,
    /// For `{`: the next name is a key
    expect_key: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token {
    Str,
    Key,
}

/// A call of `orm`: the method and the model of its first argument (if a literal)
struct OrmCall {
    method: String,
    model: Option<String>,
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c == b'$'
}

/// The start of the expression before `end` that is a callee: names, dots and balanced parentheses
fn callee_start(text: &str, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = end;
    while at > 0 {
        let c = bytes[at - 1];
        if is_ident(c) || c == b'.' {
            at -= 1;
        } else if c == b')' {
            let mut depth = 0usize;
            let mut open = None;
            for i in (0..at).rev() {
                match bytes[i] {
                    b')' => depth += 1,
                    b'(' => {
                        depth -= 1;
                        if depth == 0 {
                            open = Some(i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            match open {
                Some(open) => at = open,
                None => break,
            }
        } else {
            break;
        }
    }
    at
}

/// The call that the `(` at `open_at` makes, when its receiver is an `orm`
fn orm_call(text: &str, frame: &Frame, cache: bool) -> Option<OrmCall> {
    let callee = &text[callee_start(text, frame.open_at)..frame.open_at];
    let (mut receiver, method) = callee.rsplit_once('.')?;
    if !ORM_METHODS.contains(&method) {
        return None;
    }
    // `.cache({ ... })` and `.silent` between the service and the method
    loop {
        if let Some(rest) = receiver.strip_suffix(".silent") {
            receiver = rest;
        } else if receiver.ends_with(')') {
            let at = callee_start(receiver, receiver.len());
            let open = receiver[at..].find('(')? + at;
            receiver = receiver[..open].strip_suffix(".cache").filter(|_| cache)?;
        } else {
            break;
        }
    }
    let name = receiver.rsplit('.').next()?;
    if !ORM_RECEIVERS.contains(&name) {
        return None;
    }
    let model = frame.commas.first().and_then(|comma| {
        let argument = text[frame.open_at + 1..*comma].trim();
        let quote = argument.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let inner = argument.strip_prefix(quote)?.strip_suffix(quote)?;
        (!inner.is_empty() && !inner.contains(quote) && !inner.contains('\\')).then(|| inner.to_string())
    });
    Some(OrmCall { method: method.to_string(), model })
}

/// What a name at the state `stack` is
fn classify(text: &str, stack: &[Frame], token: Token, cache: bool) -> Option<(OrmKind, Option<String>)> {
    let top = stack.last()?;
    let parent = |depth: usize| stack.len().checked_sub(depth + 1).and_then(|at| stack.get(at));
    // the call that holds the values of `write` (argument 2) or `create` (argument 1, straight or in a list)
    let values_call = |frame: &Frame, in_list: bool| -> Option<(OrmKind, Option<String>)> {
        if frame.open != b'(' {
            return None;
        }
        let call = orm_call(text, frame, cache)?;
        let argument = frame.commas.len();
        ((call.method == "write" && argument == 2 && !in_list) || (call.method == "create" && argument == 1)).then(|| (OrmKind::Key, call.model.clone()))
    };
    match (top.open, token) {
        (b'(', Token::Str) => {
            let call = orm_call(text, top, cache)?;
            match (top.commas.len(), call.method.as_str()) {
                (0, _) => Some((OrmKind::Model, None)),
                (1, "call") => call.model.map(|model| (OrmKind::Method, Some(model))),
                _ => None,
            }
        }
        (b'[', Token::Str) => {
            let frame = parent(1)?;
            if frame.open != b'(' {
                return None;
            }
            let call = orm_call(text, frame, cache)?;
            (matches!(call.method.as_str(), "read" | "searchRead") && frame.commas.len() == 2).then(|| (OrmKind::Field, call.model.clone())).filter(|(_, model)| model.is_some())
        }
        (b'{', _) if top.expect_key => {
            let holder = parent(1)?;
            let (call, in_list) = if holder.open == b'[' { (parent(2)?, true) } else { (holder, false) };
            values_call(call, in_list).filter(|(_, model)| model.is_some())
        }
        _ => None,
    }
}

/// Scan `text` up to `upto`: every name of an `orm` call that is complete is given to `found`, and the state at `upto` is
/// returned: the open frames, and the string that is open there.
fn scan(text: &str, upto: usize, cache: bool, mut found: impl FnMut(OrmKind, Option<String>, StdRange<usize>, bool)) -> (Vec<Frame>, Option<(usize, u8)>) {
    let bytes = text.as_bytes();
    let upto = upto.min(bytes.len());
    let mut stack: Vec<Frame> = vec![];
    let mut i = 0;
    while i < upto {
        let c = bytes[i];
        match c {
            b'/' if bytes.get(i + 1) == Some(&b'/') => {
                while i < upto && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i = text[i + 2..].find("*/").map_or(bytes.len(), |end| i + 2 + end + 2);
                continue;
            }
            b'"' | b'\'' => {
                let start = i + 1;
                let mut j = start;
                loop {
                    if j >= upto || j >= bytes.len() || bytes[j] == b'\n' {
                        // open at the cursor (or at the end of the line: a string that is not closed)
                        return (stack, Some((start, c)));
                    }
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == c {
                        break;
                    }
                    j += 1;
                }
                if let Some((kind, model)) = classify(text, &stack, Token::Str, cache) {
                    found(kind, model, start..j, true);
                }
                i = j + 1;
                continue;
            }
            b'`' => {
                i = text[i + 1..].find('`').map_or(bytes.len(), |end| i + 1 + end + 1);
                continue;
            }
            b'(' | b'[' | b'{' => stack.push(Frame { open: c, open_at: i, commas: vec![], expect_key: c == b'{' }),
            b')' | b']' | b'}' => {
                stack.pop();
            }
            b',' => {
                if let Some(top) = stack.last_mut() {
                    top.commas.push(i);
                    if top.open == b'{' {
                        top.expect_key = true;
                    }
                }
            }
            b':' => {
                if let Some(top) = stack.last_mut().filter(|top| top.open == b'{') {
                    top.expect_key = false;
                }
            }
            c if is_ident(c) && !c.is_ascii_digit() => {
                let start = i;
                while i < bytes.len() && is_ident(bytes[i]) {
                    i += 1;
                }
                let after = text[i..].trim_start().bytes().next();
                if stack.last().is_some_and(|top| top.open == b'{' && top.expect_key)
                    && matches!(after, Some(b':' | b',' | b'}'))
                    && let Some((kind, model)) = classify(text, &stack, Token::Key, cache)
                {
                    found(kind, model, start..i, true);
                }
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    (stack, None)
}

/// The name at the byte `offset`, and where its text ends (the closing quote of the line, else the cursor)
pub fn site_at(text: &str, offset: usize, cache: bool) -> Option<OrmSite> {
    if !text.contains("orm") || offset > text.len() || !text.is_char_boundary(offset) {
        return None;
    }
    let bytes = text.as_bytes();
    let (stack, open) = scan(text, offset, cache, |_, _, _, _| {});
    if let Some((start, quote)) = open {
        let (kind, model) = classify(text, &stack, Token::Str, cache)?;
        // the closing quote on the line
        let mut end = offset;
        let mut closed = false;
        let mut j = offset;
        while j < bytes.len() && bytes[j] != b'\n' {
            if bytes[j] == b'\\' {
                j += 2;
                continue;
            }
            if bytes[j] == quote {
                end = j;
                closed = true;
                break;
            }
            j += 1;
        }
        // a quote that closes in the line but with a comma or a bracket before it is another element's
        if closed && text[offset..end].contains([',', '[', ']', ')', '(']) {
            end = offset;
            closed = false;
        }
        return Some(OrmSite { kind, model, range: start..end, closed });
    }
    // a name that is not a string: a key of the values; the word around the cursor
    let mut from = offset;
    while from > 0 && is_ident(bytes[from - 1]) {
        from -= 1;
    }
    let mut to = offset;
    while to < bytes.len() && is_ident(bytes[to]) {
        to += 1;
    }
    if from == to || bytes[from].is_ascii_digit() {
        return None;
    }
    let (stack, open) = scan(text, from, cache, |_, _, _, _| {});
    if open.is_some() || !stack.last().is_some_and(|top| top.open == b'{' && top.expect_key) {
        return None;
    }
    let (kind, model) = classify(text, &stack, Token::Key, cache)?;
    Some(OrmSite { kind, model, range: from..to, closed: true })
}

/// Every name of an `orm` call that the file holds
pub fn sites_in(text: &str, cache: bool) -> Vec<OrmSite> {
    if !text.contains("orm") {
        return vec![];
    }
    let mut sites = vec![];
    scan(text, text.len(), cache, |kind, model, range, closed| sites.push(OrmSite { kind, model, range, closed }));
    sites
}

// ————————————————————————————————————————————— answers —————————————————————————————————————————————

/// The class that stands for a model, as the files of module `from` see it
fn model_class(session: &mut SessionInfo, model: &str, from: Option<ModuleKey>) -> Option<SymbolKey> {
    let key = session.model_mgr().get_model_key(&OYarn::from(model.to_string()))?;
    let main: Vec<ModelSymbolKey> = session.model_mgr()[key].get_main_symbols(session, from).collect();
    main.first().map(|&main| main.into())
}

/// The symbols that name `site` in the Python code
fn sources_of(session: &mut SessionInfo, path: &str, site: &OrmSite, name: &str) -> Vec<SymbolKey> {
    let from = owner_of_path(session, Path::new(path));
    match site.kind {
        OrmKind::Model => {
            let Some(key) = session.model_mgr().get_model_key(&OYarn::from(name.to_string())) else { return vec![] };
            let main: Vec<ModelSymbolKey> = session.model_mgr()[key].get_main_symbols(session, from).collect();
            main.into_iter().map(SymbolKey::from).collect()
        }
        OrmKind::Method | OrmKind::Field | OrmKind::Key => {
            let Some(model) = site.model.as_deref() else { return vec![] };
            let Some(class) = model_class(session, model, from) else { return vec![] };
            let methods = site.kind == OrmKind::Method;
            let members = SymbolTable::all_members(class, session, true, !methods, methods, from, false);
            members.get(name).cloned().unwrap_or_default()
        }
    }
}

struct Read {
    path: String,
    text: String,
    site: OrmSite,
}

fn read_site(session: &SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Read> {
    let file = &session.file_mgr()[file_info];
    if !matches!(file.file_info_ast.ast, crate::core::file_mgr::Ast::JsAst(_)) {
        return None;
    }
    let offset = file.position_to_offset(line, character, session.sync_odoo.encoding);
    let text = file.text_document()?.contents().to_string();
    let site = site_at(&text, offset, session.sync_odoo.version.major >= 19)?;
    Some(Read { path: file.uri.clone(), text, site })
}

pub fn definition(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<GotoDefinitionResponse> {
    let Read { path, text, site } = read_site(session, file_info, line, character)?;
    let name = text.get(site.range.clone())?.to_string();
    let symbols = sources_of(session, &path, &site, &name);
    if symbols.is_empty() {
        return None;
    }
    let origin = byte_range_to_lsp_range(&text, site.range, session.sync_odoo.encoding);
    let mut links = vec![];
    for symbol in symbols {
        links.extend(GotoUtils::goto_source_to_location(session, &GotoSource { source: GotoSourceType::SymbolKey(symbol), origin_selection_range: Some(origin) }));
    }
    GotoUtils::dedup_locations(&mut links);
    (!links.is_empty()).then_some(GotoDefinitionResponse::Link(links))
}

pub fn hover(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Hover> {
    let Read { path, text, site } = read_site(session, file_info, line, character)?;
    let name = text.get(site.range.clone())?.to_string();
    let symbols = sources_of(session, &path, &site, &name);
    if symbols.is_empty() {
        return None;
    }
    let evals: Vec<Evaluation> = symbols.iter().map(|symbol| Evaluation::eval_from_symbol(session.st(), *symbol, Some(false))).collect();
    let value = features_utils::build_markdown_description(session, None, Some(&path), &evals, &None, None);
    if value.is_empty() {
        return None;
    }
    // the class says `OrmThing`; the string names the model
    let value = if site.kind == OrmKind::Model { format!("```text\n(model) {name}\n```\n***\n{value}") } else { value };
    let range = byte_range_to_lsp_range(&text, site.range, session.sync_odoo.encoding);
    Some(Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value }), range: Some(range) })
}

pub fn completion(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<CompletionList> {
    let Read { path, text, site } = read_site(session, file_info, line, character)?;
    let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
    let typed = text.get(site.range.start..offset.min(site.range.end).max(site.range.start))?.to_string();
    let from = owner_of_path(session, Path::new(&path));
    let mut items: Vec<CompletionItem> = vec![];
    match site.kind {
        OrmKind::Model => {
            for (name, &model) in session.model_mgr().iter_models() {
                if name.starts_with(&typed) && name.as_str() != "_unknown" && session.model_mgr()[model].has_symbols(session.st()) {
                    items.push(CompletionItem { label: name.to_string(), kind: Some(CompletionItemKind::CLASS), ..Default::default() });
                }
            }
        }
        OrmKind::Method | OrmKind::Field | OrmKind::Key => {
            let model = site.model.as_deref()?;
            let class = model_class(session, model, from)?;
            let methods = site.kind == OrmKind::Method;
            add_model_attributes(session, &mut items, from, class, false, !methods, methods, &typed, &None);
            // a method of the public interface, not a private or a magic one
            if methods {
                items.retain(|item| !item.label.starts_with('_'));
            }
        }
    }
    if items.is_empty() {
        return None;
    }
    // the edit is over the name, which the client then replaces whole (a field of the model keeps its own text)
    let range = byte_range_to_lsp_range(&text, site.range.clone(), session.sync_odoo.encoding);
    for item in items.iter_mut() {
        item.text_edit = Some(CompletionTextEdit::Edit(TextEdit { range, new_text: item.label.clone() }));
        item.insert_text = None;
    }
    items.sort_by(|a, b| a.label.cmp(&b.label));
    items.dedup_by(|a, b| a.label == b.label);
    Some(CompletionList { is_incomplete: false, items })
}

/// The places of the Python declaration of the name and the other places of the JS files of the loaded modules that name it
pub fn references(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Vec<Location>> {
    let Read { path, text, site } = read_site(session, file_info, line, character)?;
    if !matches!(site.kind, OrmKind::Field | OrmKind::Key | OrmKind::Method) {
        return None;
    }
    let name = text.get(site.range.clone())?.to_string();
    let symbols = sources_of(session, &path, &site, &name);
    if symbols.is_empty() {
        return None;
    }
    let mut locations: Vec<Location> = vec![];
    for symbol in symbols {
        for link in GotoUtils::goto_source_to_location(session, &GotoSource { source: GotoSourceType::SymbolKey(symbol), origin_selection_range: None }) {
            locations.push(Location { uri: link.target_uri, range: link.target_selection_range });
        }
    }
    let wanted = (site.model.clone(), name.clone());
    let modules = crate::features::references::ReferenceFeature::loaded_modules(session);
    let dirs: Vec<String> = modules.into_iter().map(|module| session.st()[module].path.clone()).collect();
    for dir in dirs {
        for file in crate::core::module_index::javascript_files(Path::new(&dir)) {
            let file = file.sanitize();
            let Some(content) = session.file_mgr().get_file_info(&file).and_then(|info| session.file_mgr()[info].text_document().map(|d| d.contents().to_string()))
                .or_else(|| crate::utils::read_source(&file).ok()) else { continue };
            if !content.contains(&name) {
                continue;
            }
            for other in sites_in(&content, session.sync_odoo.version.major >= 19) {
                if matches!(other.kind, OrmKind::Field | OrmKind::Key | OrmKind::Method)
                    && (other.model.clone(), content.get(other.range.clone()).unwrap_or_default().to_string()) == wanted
                    && (other.kind == OrmKind::Method) == (site.kind == OrmKind::Method)
                {
                    locations.push(Location { uri: FileMgr::pathname2uri(&file), range: byte_range_to_lsp_range(&content, other.range, session.sync_odoo.encoding) });
                }
            }
        }
    }
    locations.sort_by_key(|l| (l.uri.to_string(), l.range.start.line, l.range.start.character));
    locations.dedup_by(|a, b| a.uri == b.uri && a.range == b.range);
    Some(locations)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Option<OrmSite> {
        let offset = text.find('|').unwrap();
        site_at(&text.replacen('|', "", 1), offset, true)
    }

    #[test]
    fn the_places_of_the_names() {
        let site = at("this.orm.read(\"res.|\", ids, [\"name\"]);").unwrap();
        assert_eq!((site.kind, site.model, site.closed), (OrmKind::Model, None, true));
        let site = at("this.orm.call(\"res.partner\", \"na|\", []);").unwrap();
        assert_eq!((site.kind, site.model.as_deref()), (OrmKind::Method, Some("res.partner")));
        let site = at("this.orm.searchRead(\"res.partner\", [], [\"name\", \"em|\"]);").unwrap();
        assert_eq!((site.kind, site.model.as_deref()), (OrmKind::Field, Some("res.partner")));
        let site = at("this.orm.write(\"res.partner\", ids, { na| });").unwrap();
        assert_eq!((site.kind, site.model.as_deref()), (OrmKind::Key, Some("res.partner")));
        let site = at("this.orm.create(\"res.partner\", [{ name: 1, em| }]);").unwrap();
        assert_eq!(site.kind, OrmKind::Key);
        assert!(at("this.orm.searchRead(\"orm.|").is_some_and(|site| !site.closed));
    }

    #[test]
    fn what_is_no_name() {
        assert!(at("this.other.read(\"res.|\", ids, []);").is_none());
        assert!(at("this.orm.call(\"res.partner\", ids, \"na|\");").is_none());
        assert!(at("this.orm.read(model, ids, [\"na|\"]);").is_none());
        assert!(at("this.orm.read(\"res.partner\", [\"na|\"]);").is_none());
        assert!(at("// this.orm.read(\"res.|\")").is_none());
    }

    #[test]
    fn the_receiver_forms() {
        for receiver in ["this.orm", "this.ormService", "this._orm", "orm", "this.orm.silent", "this.orm.cache({ type: \"disk\" })"] {
            assert_eq!(at(&format!("await {receiver}.read(\"res.|\", ids, []);")).map(|site| site.kind), Some(OrmKind::Model), "{receiver}");
        }
    }

    #[test]
    fn the_names_of_a_file() {
        let sites = sites_in("this.orm.write(\"a.b\", ids, { c: 1, d });\nthis.orm.read(\"a.b\", ids, [\"e\"]);", true);
        let kinds: Vec<OrmKind> = sites.iter().map(|site| site.kind.clone()).collect();
        assert_eq!(kinds, vec![OrmKind::Model, OrmKind::Key, OrmKind::Key, OrmKind::Model, OrmKind::Field]);
    }
}
