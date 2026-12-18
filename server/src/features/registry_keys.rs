//! Registry keys named as strings: definition, hover, completion and references on `useService("orm")`,
//! `registry.category("fields").get("char")` and `<field widget="char">` (docs/work/js-impl/DESIGN-C.md, sections 3 and 4).
//!
//! The answers come from the index of `core::js_registry` alone: they need no TypeScript. A key that no registration
//! names gives `None` everywhere, so the request goes on as it did before.

use std::collections::BTreeSet;
use std::ops::Range as StdRange;
use std::path::Path;

use lsp_types::{CompletionItem, CompletionItemKind, CompletionList, CompletionTextEdit, GotoDefinitionResponse, Hover, HoverContents, Location, LocationLink, MarkupContent, MarkupKind, Range, TextEdit};
use roxmltree::Node;
use ruff_text_size::TextRange;

use crate::constants::OYarn;
use crate::core::file_mgr::{Ast, FileInfoKey, FileMgr};
use crate::core::js_module_scope::{closure_prefixes, owner_of_path};
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::js_registry::{JsKeyOp, JsKeyValue, Known, SEP, Scope, is_known, is_test_path, key_names};
use crate::utils::range_to_text_range;
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::features::owl_virtual::byte_range_to_lsp_range;
use crate::features::xml_ast_utils::{XmlAstUtils, XmlScope};
use crate::features::xml_repair;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet, PathSanitizer};

/// The categories whose keys XML names
const XML_CATEGORIES: [&str; 7] = ["fields", "formatters", "view_widgets", "views", "actions", "kanban_examples", "public_components"];

/// The elements that are a view, for the type of the fields below them. Not `SUBVIEW_TAGS`: Odoo 20 has `card` too.
const VIEW_ELEMENTS: [&str; 15] = ["form", "list", "tree", "kanban", "card", "graph", "pivot", "calendar", "gantt", "activity", "map", "cohort", "hierarchy", "search", "dashboard"];

fn y(text: &str) -> OYarn {
    OYarn::from(text.to_string())
}

// ————————————————————————————————————————————— shared —————————————————————————————————————————————

/// One registration, owned: it outlives the borrow of the index
#[derive(Debug, Clone)]
struct Registration {
    path: String,
    range: TextRange,
    module: String,
    force: bool,
    value: Option<Box<JsKeyValue>>,
}

/// The module that owns the file
fn module_name(session: &SessionInfo, path: &str) -> String {
    owner_of_path(session, Path::new(path)).map(|module| session.st()[module].dir_name.to_string()).unwrap_or_default()
}

/// The prefixes of the module of `path` and of its dependency closure
fn requester_prefixes(session: &SessionInfo, path: &str) -> Option<Vec<String>> {
    Some(closure_prefixes(session, owner_of_path(session, Path::new(path))?))
}

/// The registrations of `key` in `category` that a file of `requester` sees: those of its dependency closure, else
/// any of the loaded modules. `force` ones first.
fn registrations(session: &SessionInfo, requester: &str, category: &str, key: &str) -> Vec<Registration> {
    let mgr = &session.sync_odoo.js_registry;
    let prefixes = requester_prefixes(session, requester);
    let mut found = match &prefixes {
        Some(prefixes) => mgr.adds(session, category, key, Scope::Under(prefixes)),
        None => vec![],
    };
    if found.is_empty() {
        found = mgr.adds(session, category, key, Scope::Anywhere);
    }
    // The mocks of `static/tests` are forced, and so came first. Code outside the tests names the real registration,
    // and the mocks only when nothing else is left; a test file sees the real one first and the mocks after it.
    let is_test = |path: &str| is_test_path(path);
    if is_test(requester) {
        found.sort_by_key(|f| is_test(f.path) && f.path != requester);
    } else if found.iter().any(|f| !is_test(f.path)) {
        found.retain(|f| !is_test(f.path));
    }
    found.into_iter().map(|f| Registration {
        path: f.path.to_string(),
        range: f.record.range,
        module: module_name(session, f.path),
        force: matches!(f.record.op, JsKeyOp::Add { force: true }),
        value: f.record.value.clone(),
    }).collect()
}

fn links(session: &mut SessionInfo, origin: Range, registrations: &[Registration]) -> Vec<LocationLink> {
    registrations.iter().map(|registration| {
        let range = FileMgr::text_range_to_range(session, &registration.path, registration.range);
        LocationLink { origin_selection_range: Some(origin), target_uri: FileMgr::pathname2uri(&registration.path), target_range: range, target_selection_range: range }
    }).collect()
}

fn location(session: &mut SessionInfo, path: &str, range: TextRange) -> Location {
    Location { uri: FileMgr::pathname2uri(path), range: FileMgr::text_range_to_range(session, path, range) }
}

fn hover_of(category: &str, key: &str, registrations: &[Registration], range: Range) -> Hover {
    let category = category.replace(SEP, "/");
    let mut text = format!("**{category}** `{key}`\n");
    for registration in registrations {
        let file = Path::new(&registration.path).file_name().and_then(|name| name.to_str()).unwrap_or_default();
        text.push_str(&format!("\n- module `{}`, file `{file}`", registration.module));
        if registration.force {
            text.push_str(", force");
        }
        if let Some(value) = &registration.value {
            if let Some(name) = &value.name {
                text.push_str(&format!("\n  - value `{name}`"));
            }
            if let Some(component) = &value.component {
                text.push_str(&format!("\n  - component `{component}`"));
            }
            if !value.supported_types.is_empty() {
                let types: Vec<&str> = value.supported_types.iter().map(|t| t.as_str()).collect();
                text.push_str(&format!("\n  - supported types: {}", types.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ")));
            }
        }
    }
    Hover { contents: HoverContents::Markup(MarkupContent { kind: MarkupKind::Markdown, value: text }), range: Some(range) }
}

/// The strings a reference to `key` may spell: the key, and what follows each dot (`list.x` is written `x` too)
fn spellings(key: &str) -> Vec<String> {
    let mut found = vec![key.to_string()];
    found.extend(key.match_indices('.').map(|(at, _)| key[at + 1..].to_string()).filter(|rest| !rest.is_empty()));
    found
}

/// What a file must spell to name `key` of `category`
pub fn needles(category: &str, key: &str) -> Vec<String> {
    let mut found = vec![];
    for spelling in spellings(key) {
        found.push(format!("\"{spelling}\""));
        found.push(format!("'{spelling}'"));
        found.push(format!("`{spelling}`"));
        found.push(format!(">{spelling}<"));
    }
    if category == "services" {
        found.push(format!("services.{key}"));
    }
    found
}

/// `modules_scope = "dependencies"`: the modules that name the key quoted are loaded. True if modules were loaded.
pub fn load_modules_naming(session: &mut SessionInfo, category: &str, key: &str) -> bool {
    session.sync_odoo.module_index.is_some() && SyncOdoo::load_modules_mentioning(session, &needles(category, key), true, false, None)
}

// ————————————————————————————————————————————— JS —————————————————————————————————————————————

/// The registry key under the cursor of a JS file
#[derive(Debug, Clone)]
pub struct JsSite {
    pub category: OYarn,
    pub key: OYarn,
    pub range: TextRange,
    /// `this.services.x`, `env.services.x`: a member access, which TypeScript may know better
    pub member: bool,
}

/// The key of the file at the byte `offset`, with its category told now
pub fn js_site(session: &SessionInfo, path: &str, offset: usize) -> Option<JsSite> {
    let mgr = &session.sync_odoo.js_registry;
    let mut records = mgr.records_at(path, offset);
    let record = records.next()?;
    let category = mgr.category_path(session, path, &record.category)?;
    // a constant that names the key of two categories names neither of them for sure
    if records.any(|other| mgr.category_path(session, path, &other.category).as_ref() != Some(&category)) {
        return None;
    }
    Some(JsSite { category, key: record.key.clone(), range: record.range, member: record.op == JsKeyOp::ServiceMember })
}

fn js_site_at(session: &SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<(String, JsSite)> {
    if !matches!(session.file_mgr()[file_info].file_info_ast.ast, Ast::JsAst(_)) {
        return None;
    }
    let file = &session.file_mgr()[file_info];
    let offset = file.position_to_offset(line, character, session.sync_odoo.encoding);
    let path = file.uri.clone();
    let site = js_site(session, &path, offset)?;
    Some((path, site))
}

/// TypeScript has a definition of the member at the place that is not a declaration of types: it is a property of the
/// code, not a service (`this.services = { ui: 1 }`)
fn typescript_owns(session: &mut SessionInfo, path: &str, line: u32, character: u32) -> bool {
    let Some(bridge) = session.sync_odoo.tsserver_bridge.as_mut() else { return false };
    bridge.get_definition(path, line, character).iter().any(|(file, ..)| !file.ends_with(".d.ts"))
}

/// The hover of TypeScript, when it knows more than `any`
fn typescript_type(session: &mut SessionInfo, path: &str, line: u32, character: u32) -> Option<String> {
    let text = session.sync_odoo.tsserver_bridge.as_mut()?.get_hover(path, line, character)?;
    let declaration = text.lines().find(|l| !l.starts_with("```") && !l.trim().is_empty())?;
    let declaration = declaration.trim();
    (declaration != "any" && !declaration.ends_with(": any")).then_some(text)
}

pub fn definition_js(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<GotoDefinitionResponse> {
    let (path, site) = js_site_at(session, file_info, line, character)?;
    if site.member && typescript_owns(session, &path, line, character) {
        return None;
    }
    let found = registrations(session, &path, &site.category, &site.key);
    if found.is_empty() {
        return None;
    }
    let origin = FileMgr::text_range_to_range(session, &path, site.range);
    Some(GotoDefinitionResponse::Link(links(session, origin, &found)))
}

pub fn hover_js(session: &mut SessionInfo, path: &str, line: u32, character: u32) -> Option<Hover> {
    let file_info = session.file_mgr().get_file_info(path)?;
    let (path, site) = js_site_at(session, file_info, line, character)?;
    let found = registrations(session, &path, &site.category, &site.key);
    if found.is_empty() {
        return None;
    }
    let origin = FileMgr::text_range_to_range(session, &path, site.range);
    let mut hover = hover_of(&site.category, &site.key, &found, origin);
    // a member access has a type that TypeScript tells: the facts of the key come below it
    if site.member && let Some(typed) = typescript_type(session, &path, line, character)
        && let HoverContents::Markup(markup) = &mut hover.contents
    {
        markup.value = format!("{typed}\n\n---\n\n{}", markup.value);
    }
    Some(hover)
}

/// Find References from a key of a JS file: its uses in JS and, for the categories XML names, in XML. With `load`
/// (`modules_scope = "dependencies"`) the modules that name the key are loaded first. Not with `load`: no XML.
pub fn references_js(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32, load: bool) -> Option<Vec<Location>> {
    let (path, site) = js_site_at(session, file_info, line, character)?;
    if site.member && typescript_owns(session, &path, line, character) {
        return None;
    }
    references_of(session, &site.category, &site.key, load)
}

/// The key under the cursor of a JS file, for the load of the modules that name it
pub fn js_key_at(session: &SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<(OYarn, OYarn)> {
    js_site_at(session, file_info, line, character).map(|(_, site)| (site.category, site.key))
}

fn references_of(session: &mut SessionInfo, category: &str, key: &str, with_xml: bool) -> Option<Vec<Location>> {
    let uses: Vec<(String, TextRange)> = session.sync_odoo.js_registry.uses(session, category, key, Scope::Anywhere).into_iter().map(|f| (f.path.to_string(), f.record.range)).collect();
    let mut locations: Vec<Location> = uses.into_iter().map(|(path, range)| location(session, &path, range)).collect();
    if with_xml && XML_CATEGORIES.contains(&category) {
        locations.extend(xml_references(session, category, key));
    }
    if with_xml && category == "services" {
        locations.extend(template_references(session, key));
    }
    if with_xml && matches!(category, "web_tour.tours" | "actions") {
        locations.extend(python_uses(session, category, key));
    }
    if locations.is_empty() {
        return None;
    }
    locations.sort_by_key(|l| (l.uri.to_string(), l.range.start.line, l.range.start.character));
    locations.dedup_by(|a, b| a.uri == b.uri && a.range == b.range);
    Some(locations)
}

// ————— completion in JS —————

/// The string being written at `offset`: the position of its opening quote, and the quote
fn open_string(text: &str, offset: usize) -> Option<(usize, char)> {
    let line_start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    let mut open: Option<(usize, char)> = None;
    let mut escaped = false;
    let mut previous = '\0';
    for (at, c) in text[line_start..offset].char_indices() {
        let at = line_start + at;
        match open {
            Some((_, quote)) => {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == quote {
                    open = None;
                }
            }
            None => {
                if c == '/' && previous == '/' {
                    return None;
                }
                if matches!(c, '"' | '\'' | '`') {
                    open = Some((at, c));
                }
            }
        }
        previous = c;
    }
    open
}

/// The end of the string whose content starts at `from`: its closing quote on the line, else `offset`. In a list a
/// comma or a bracket before that quote says the string at the caret has none: the quote is the next element's, and
/// the answer says that the edit has to write the closing quote.
fn string_end(text: &str, from: usize, offset: usize, quote: char, list: bool) -> (usize, bool) {
    let mut escaped = false;
    for (at, c) in text[offset..].char_indices() {
        if c == '\n' {
            break;
        }
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == quote {
            let end = offset + at;
            if list && text[offset..end].contains([',', '[', ']']) {
                return (offset.max(from), true);
            }
            return (end, false);
        }
    }
    (offset.max(from), false)
}

/// The category an expression before a `.get(` or `.category(` names
#[derive(Debug, PartialEq, Eq)]
enum Receiver {
    /// `registry` and the names of `.category("a").category("b")`
    Names(Vec<String>),
    /// A constant and the names after it
    Constant(String, Vec<String>),
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

fn receiver_of(before: &str) -> Option<Receiver> {
    let mut rest = before.trim_end();
    let mut names = vec![];
    loop {
        if let Some(inner_end) = rest.strip_suffix(')') {
            // the matching parenthesis
            let mut depth = 1;
            let mut open = None;
            for (at, c) in inner_end.char_indices().rev() {
                match c {
                    ')' => depth += 1,
                    '(' => {
                        depth -= 1;
                        if depth == 0 {
                            open = Some(at);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let open = open?;
            let argument = inner_end[open + 1..].trim();
            let name = argument.strip_prefix(['"', '\'', '`']).and_then(|a| a.strip_suffix(['"', '\'', '`']))?;
            names.push(name.to_string());
            rest = inner_end[..open].trim_end().strip_suffix(".category")?.trim_end();
        } else {
            let word_start = rest.char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map(|(at, _)| at)?;
            let word = &rest[word_start..];
            names.reverse();
            return Some(if word == "registry" { Receiver::Names(names) } else { Receiver::Constant(word.to_string(), names) });
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum KeyContext {
    /// `useService("`, `getService("`
    Services,
    /// An element of `dependencies: [..]`, `services = [..]`
    ServiceList,
    /// `.get("`, `.contains("`, `.remove("` of a category
    Keys(Receiver),
    /// `.category("`
    Categories(Receiver),
}

/// What the string that starts after `before` is the argument of
fn key_context(before: &str) -> Option<KeyContext> {
    let trimmed = before.trim_end();
    if let Some(call) = trimmed.strip_suffix('(') {
        let call = call.trim_end();
        let word_start = call.char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(call.len(), |(at, _)| at);
        return match &call[word_start..] {
            "useService" | "getService" => Some(KeyContext::Services),
            word if call[..word_start].ends_with('.') => {
                let receiver = receiver_of(&call[..word_start - 1])?;
                match word {
                    "category" => Some(KeyContext::Categories(receiver)),
                    "get" | "contains" | "remove" => Some(KeyContext::Keys(receiver)),
                    _ => None,
                }
            }
            _ => None,
        };
    }
    // `dependencies: [ "a", "` and the lists of services
    let mut rest = trimmed;
    loop {
        rest = rest.trim_end();
        if let Some(without) = rest.strip_suffix(',') {
            rest = without;
            continue;
        }
        if let Some(quote) = rest.chars().next_back().filter(|c| matches!(c, '"' | '\'' | '`')) {
            let body = &rest[..rest.len() - 1];
            rest = &body[..body.rfind(quote)?];
            continue;
        }
        break;
    }
    let rest = rest.strip_suffix('[')?.trim_end();
    // `static dependencies = [..]` is no list of services: the plugins of the editor name each other so
    let (rest, colon) = match rest.strip_suffix(':') {
        Some(rest) => (rest, true),
        None => (rest.strip_suffix('=')?, false),
    };
    let rest = rest.trim_end();
    let word_start = rest.char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map(|(at, _)| at)?;
    match &rest[word_start..] {
        "dependencies" if colon => Some(KeyContext::ServiceList),
        "services" => Some(KeyContext::ServiceList),
        _ => None,
    }
}

/// A file that names `registry` imports it; a file that does not (the Odoo file of the tests of the registry makes its
/// own) has another thing by that name. A file whose imports are not known (it does not parse) is given the doubt.
fn registry_is_imported(session: &SessionInfo, file_info: FileInfoKey) -> bool {
    let Ast::JsAst(ast) = &session.file_mgr()[file_info].file_info_ast.ast else { return true };
    let imports = &ast.interface.named_imports;
    imports.is_empty() || imports.iter().any(|import| import.name == "registry")
}

/// Whether `before` (the text of the file up to the caret) declares `name` again in a nested place: an indented
/// `const`/`let`/`var` that does not take the registry in (`const x = registry.category(..)` is the constant itself), or
/// a parameter of a function. Not the scope of the declaration but its place is what is known here: the declaration hides
/// the name from there on, the way it does inside its function, which is where it is meant to stand.
fn name_is_hidden(before: &str, name: &str) -> bool {
    let bytes = before.as_bytes();
    let word = |at: usize| {
        let end = at + name.len();
        !(at > 0 && (bytes[at - 1].is_ascii_alphanumeric() || matches!(bytes[at - 1], b'_' | b'$' | b'.')))
            && !(end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || matches!(bytes[end], b'_' | b'$')))
    };
    for (at, _) in before.match_indices(name) {
        if !word(at) {
            continue;
        }
        let line_start = before[..at].rfind('\n').map_or(0, |n| n + 1);
        let head = before[line_start..at].trim_end();
        let declared = ["const", "let", "var"].iter().any(|keyword| head.ends_with(keyword) && head[..head.len() - keyword.len()].trim().is_empty());
        if declared {
            let indented = before[line_start..].starts_with([' ', '\t']);
            let rest = before[at + name.len()..].trim_start();
            let takes_registry = rest.strip_prefix('=').is_some_and(|init| init.trim_start().starts_with("registry"));
            if indented && !takes_registry {
                return true;
            }
            continue;
        }
        // a parameter: `(` or `,` before, `,` `)` or `=` after, and a body or an arrow after the closing parenthesis
        let prev = before[..at].trim_end().chars().next_back();
        let next = before[at + name.len()..].trim_start().chars().next();
        if matches!(prev, Some('(' | ',')) && matches!(next, Some(',' | ')' | '=')) {
            let Some(open_at) = before[..at].rfind('(') else { continue };
            let Some(close) = before[at..].find(')') else { continue };
            let after = before[at + close + 1..].trim_start();
            let callee = before[..open_at].trim_end();
            let keyword = ["if", "while", "for", "switch"].iter().any(|k| callee.ends_with(k));
            if !keyword {
                // the name is hidden inside the function only: where its block closed before the caret, it is not. An arrow without a
                // block, or a block whose end cannot be told, gives the doubt to the completion.
                let body = if after.starts_with('{') { Some(after) } else { after.strip_prefix("=>").map(str::trim_start).filter(|b| b.starts_with('{')) };
                if let Some(body) = body && block_is_open(body) {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether the block that `text` starts (at its `{`) is still open at the end of `text`. Strings, template literals, comments and
/// regular expressions are skipped as far as a scan can tell; a scan that is lost says the block is closed.
fn block_is_open(text: &str) -> bool {
    let mut depth = 0i32;
    let mut chars = text.char_indices().peekable();
    while let Some((_, c)) = chars.next() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth <= 0 {
                    return false;
                }
            }
            '"' | '\'' | '`' => {
                let mut closed = false;
                while let Some((_, d)) = chars.next() {
                    if d == '\\' {
                        chars.next();
                    } else if d == c {
                        closed = true;
                        break;
                    }
                }
                if !closed {
                    return depth > 0;
                }
            }
            '/' if chars.peek().is_some_and(|(_, n)| *n == '/') => {
                for (_, d) in chars.by_ref() {
                    if d == '\n' {
                        break;
                    }
                }
            }
            '/' if chars.peek().is_some_and(|(_, n)| *n == '*') => {
                chars.next();
                let mut prev = ' ';
                for (_, d) in chars.by_ref() {
                    if prev == '*' && d == '/' {
                        break;
                    }
                    prev = d;
                }
            }
            _ => {}
        }
    }
    depth > 0
}

/// The category path a receiver names
fn receiver_category(session: &SessionInfo, file_info: FileInfoKey, path: &str, receiver: &Receiver, before: &str) -> Option<String> {
    let hidden = match receiver {
        Receiver::Names(_) => name_is_hidden(before, "registry"),
        Receiver::Constant(name, _) => name_is_hidden(before, name),
    };
    if hidden {
        return None;
    }
    let join = |base: String, names: &[String]| names.iter().fold(base, |all, name| if all.is_empty() { name.clone() } else { format!("{all}{SEP}{name}") });
    match receiver {
        Receiver::Names(_) if !registry_is_imported(session, file_info) => None,
        Receiver::Names(names) => Some(join(String::new(), names)),
        Receiver::Constant(name, names) => {
            let mgr = &session.sync_odoo.js_registry;
            let base = mgr.constant_category(session, path, name).or_else(|| {
                // an imported constant: the file may not parse and have lost its imports, then it is not offered
                let Ast::JsAst(ast) = &session.file_mgr()[file_info].file_info_ast.ast else { return None };
                let import = ast.interface.named_imports.iter().find(|import| &import.name == name)?;
                let source = crate::core::js_arch_builder::ImportSource {
                    specifier: import.specifier.clone(),
                    kind: crate::core::js_arch_builder::JsImportKind::Named(name.clone()),
                };
                mgr.category_path(session, path, &crate::core::js_registry::CategoryRef::Imported(Box::new(crate::core::js_registry::ImportedCategory { source, sub: y("") })))
            })?;
            Some(join(base.to_string(), names))
        }
    }
}

/// The completion of the keys at a string of a JS file, or `None` when the cursor is in no string that names one
pub fn completion_js(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<CompletionList> {
    let file = &session.file_mgr()[file_info];
    if !matches!(file.file_info_ast.ast, Ast::JsAst(_)) {
        return None;
    }
    let path = file.uri.clone();
    let encoding = session.sync_odoo.encoding;
    let offset = file.position_to_offset(line, character, encoding);
    let text = file.text_document()?.contents().to_string();
    let (quote_at, quote) = open_string(&text, offset)?;
    let context = key_context(&text[..quote_at])?;
    let from = quote_at + 1;
    let (to, close) = string_end(&text, from, offset, quote, matches!(context, KeyContext::ServiceList));
    let prefixes = requester_prefixes(session, &path);
    let scope = prefixes.as_deref().map_or(Scope::Anywhere, Scope::Under);
    let tests = is_test_path(&path);
    let labels: Vec<String> = {
        let mgr = &session.sync_odoo.js_registry;
        match &context {
            KeyContext::Services | KeyContext::ServiceList => mgr.keys(session, "services", scope, tests).into_iter().map(|f| f.record.key.to_string()).collect(),
            KeyContext::Keys(receiver) => {
                let category = receiver_category(session, file_info, &path, receiver, &text[..quote_at])?;
                mgr.keys(session, &category, scope, tests).into_iter().map(|f| f.record.key.to_string()).collect()
            }
            KeyContext::Categories(receiver) => {
                let parent = receiver_category(session, file_info, &path, receiver, &text[..quote_at])?;
                let prefix = if parent.is_empty() { String::new() } else { format!("{parent}{SEP}") };
                // the categories that code registers or reads, and those that Odoo's own types declare (misspelled ones too)
                // (a name that no code writes in `.category("name")`, such as a misspelling of Odoo's types, is left out)
                let mentioned = mgr.mentioned_categories(scope);
                let declared: Vec<String> = session.sync_odoo.tsserver_bridge.as_ref().map(|bridge| bridge.declared_category_names()).unwrap_or_default()
                    .into_iter().filter(|name| mentioned.iter().any(|m| m.as_str() == name.as_str() || m.as_str().starts_with(&format!("{name}{SEP}")))).collect();
                let names: BTreeSet<String> = mgr.categories(session, scope).iter().map(|category| category.as_str().to_string()).chain(declared)
                    .filter_map(|category| category.strip_prefix(prefix.as_str()).map(str::to_string))
                    .filter_map(|rest| rest.split(SEP).next().map(str::to_string))
                    .collect();
                names.into_iter().collect()
            }
        }
    };
    if labels.is_empty() {
        return None;
    }
    let range = session.file_mgr()[file_info].std_range_to_range(&(from..to), encoding);
    let items = labels.into_iter().map(|label| CompletionItem {
        kind: Some(CompletionItemKind::VALUE),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: if close { format!("{label}{quote}") } else { label.clone() } })),
        label,
        ..CompletionItem::default()
    }).collect();
    Some(CompletionList { is_incomplete: false, items })
}

// ————————————————————————————————————————————— XML —————————————————————————————————————————————

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum XmlKind {
    FieldWidget,
    ViewWidget,
    JsClass,
    ClientTag,
    KanbanExamples,
    OwlComponent,
}

/// What an XML file names of the registries, at one place
#[derive(Debug, Clone)]
pub struct XmlSite {
    /// The value, without quotes
    pub range: StdRange<usize>,
    pub value: String,
    pub kind: XmlKind,
    /// The type of the view that holds it (`tree` is `list`); `None` when it is not known
    pub view_type: Option<String>,
    /// `js_class` of the view element, if not empty
    pub js_class: Option<String>,
    /// Inside the `card` template of a kanban (Odoo 20)
    pub card: bool,
    /// The `<field name>` and its model, for the order of the completion
    pub field: Option<(String, OYarn)>,
    /// The text of `<attribute name="widget">`, which may name a view widget as well
    pub attribute_text: bool,
}

/// A key a place may mean
#[derive(Debug, Clone)]
enum Candidate {
    Exact(&'static str, String),
    /// Any key of the category that ends in `.suffix`
    Suffix(&'static str, String),
}

fn normal_view_type(tag: &str) -> &str {
    if tag == "tree" { "list" } else { tag }
}

impl XmlSite {
    /// The prefix the registry of fields has for the view: `list`, `form`, `kanban`, `card` (Odoo 20)
    fn view_prefix(&self, major: u32) -> Option<String> {
        let view = self.view_type.as_deref()?;
        Some(if view == "kanban" && self.card && major >= 20 { "card".to_string() } else { view.to_string() })
    }

    /// The keys the value may mean, in the order Odoo tries them
    fn candidates(&self, major: u32) -> Vec<Candidate> {
        let value = self.value.clone();
        if value.is_empty() {
            return vec![];
        }
        match self.kind {
            XmlKind::ViewWidget => vec![Candidate::Exact("view_widgets", value)],
            XmlKind::JsClass => vec![Candidate::Exact("views", value)],
            XmlKind::ClientTag => vec![Candidate::Exact("actions", value)],
            XmlKind::KanbanExamples => vec![Candidate::Exact("kanban_examples", value)],
            XmlKind::OwlComponent => vec![Candidate::Exact("public_components", value)],
            XmlKind::FieldWidget => match self.view_prefix(major) {
                Some(view) if matches!(view.as_str(), "pivot" | "graph") => vec![Candidate::Exact("formatters", value)],
                Some(view) => {
                    let mut found = vec![];
                    if let Some(js_class) = &self.js_class {
                        found.push(Candidate::Exact("fields", format!("{js_class}.{value}")));
                    }
                    found.push(Candidate::Exact("fields", format!("{view}.{value}")));
                    found.push(Candidate::Exact("fields", value));
                    found
                }
                None => vec![Candidate::Exact("fields", value.clone()), Candidate::Suffix("fields", value.clone()), Candidate::Exact("formatters", value)],
            },
        }
    }
}

/// The key a site means, and its registrations
struct Resolved {
    category: OYarn,
    key: OYarn,
    registrations: Vec<Registration>,
}

fn resolve(session: &SessionInfo, requester: &str, candidates: &[Candidate]) -> Option<Resolved> {
    let try_key = |category: &str, key: &str| -> Option<Resolved> {
        let registrations = registrations(session, requester, category, key);
        (!registrations.is_empty()).then(|| Resolved { category: y(category), key: y(key), registrations })
    };
    for candidate in candidates {
        match candidate {
            Candidate::Exact(category, key) => {
                if let Some(found) = try_key(category, key) {
                    return Some(found);
                }
            }
            Candidate::Suffix(category, suffix) => {
                let ending = format!(".{suffix}");
                let mut keys: Vec<String> = session.sync_odoo.js_registry.keys(session, category, Scope::Anywhere, true).into_iter()
                    .map(|f| f.record.key.to_string()).filter(|key| key.ends_with(&ending)).collect();
                keys.sort();
                if let Some(found) = keys.iter().find_map(|key| try_key(category, key)) {
                    return Some(found);
                }
            }
        }
    }
    None
}

/// The walk of an XML tree that collects the sites of section 4
struct Walk<'s> {
    /// Collect every site; else the one at `offset`
    offset: Option<usize>,
    text: &'s str,
    /// The text of the file, and the values in it that miss their closing quote (the repair empties those)
    original: &'s str,
    open: &'s [xml_repair::OpenValue],
    out: Vec<XmlSite>,
}

impl<'s> Walk<'s> {
    fn visit<'a, 'i>(&mut self, session: &mut SessionInfo, node: Node<'a, 'i>, scope: XmlScope<'a>, stack: &mut Vec<Node<'a, 'i>>) {
        if !node.is_element() {
            return;
        }
        if let Some(offset) = self.offset
            && (offset < node.range().start || offset > node.range().end)
            // the repair ends a tag whose value is not finished before that value
            && !self.open.iter().any(|open| open.element == node.range().start && open.value.start <= offset && offset <= open.value.end)
        {
            return;
        }
        self.sites_of(session, node, &scope, stack);
        let child_scope = scope.for_children(session, &node);
        stack.push(node);
        for child in node.children() {
            self.visit(session, child, child_scope, stack);
        }
        stack.pop();
    }

    fn wanted(&self, range: &StdRange<usize>) -> bool {
        self.offset.is_none_or(|offset| range.start <= offset && offset <= range.end)
    }

    fn sites_of<'a, 'i>(&mut self, session: &mut SessionInfo, node: Node<'a, 'i>, scope: &XmlScope<'a>, stack: &[Node<'a, 'i>]) {
        let tag = node.tag_name().name();
        // the view that holds the node: the nearest view element, else what the extension extends
        let context = |session: &mut SessionInfo, kind: XmlKind, range: StdRange<usize>, value: String| {
            let view = stack.iter().rev().find(|ancestor| VIEW_ELEMENTS.contains(&ancestor.tag_name().name()));
            let view_type = match view {
                Some(view) => Some(normal_view_type(view.tag_name().name()).to_string()),
                // an extension: the view element at the place it extends, else the root of the base view
                None => scope.located_view_tag(&node, &VIEW_ELEMENTS).map(|tag| normal_view_type(&tag).to_string())
                    .or_else(|| scope.view_base_at(&node).root.as_deref().map(|root| normal_view_type(root).to_string())),
            };
            let js_class = view.and_then(|view| view.attribute("js_class")).filter(|js_class| !js_class.is_empty()).map(str::to_string);
            let card = stack.iter().any(|ancestor| ancestor.has_tag_name("t") && ancestor.attribute("t-name") == Some("card"));
            let field = (tag == "field").then(|| node.attribute("name").zip(scope.model_name(session))).flatten().map(|(name, model)| (name.to_string(), model));
            XmlSite { range, value, kind, view_type, js_class, card, field, attribute_text: false }
        };
        // the repair blanks an attribute that was not finished: it is not among the attributes of the node, but in `open`
        let mut attributes: Vec<(String, StdRange<usize>, Option<String>)> = node.attributes().filter(|attribute| matches!(attribute.name(), "widget" | "name" | "js_class" | "examples")).map(|attribute| {
            let open = self.open.iter().find(|open| open.element == node.range().start && open.name == attribute.name());
            match open {
                Some(open) => (attribute.name().to_string(), open.value.clone(), Some(self.original.get(open.value.clone()).unwrap_or_default().to_string())),
                None => (attribute.name().to_string(), attribute.range_value(), None),
            }
        }).collect();
        for open in self.open.iter().filter(|open| open.element == node.range().start) {
            if !attributes.iter().any(|(name, ..)| name == &open.name) {
                attributes.push((open.name.clone(), open.value.clone(), Some(self.original.get(open.value.clone()).unwrap_or_default().to_string())));
            }
        }
        for (name, range, open_value) in attributes {
            if !self.wanted(&range) {
                continue;
            }
            let kind = match (tag, name.as_str()) {
                ("field", "widget") if scope.in_view_arch => XmlKind::FieldWidget,
                ("widget", "name") if scope.in_view_arch => XmlKind::ViewWidget,
                (_, "js_class") if scope.in_view_arch => XmlKind::JsClass,
                ("kanban", "examples") if scope.in_view_arch => XmlKind::KanbanExamples,
                ("owl-component", "name") => XmlKind::OwlComponent,
                _ => continue,
            };
            let value = open_value.unwrap_or_else(|| node.attribute(name.as_str()).unwrap_or_default().to_string());
            self.out.push(context(session, kind, range, value));
        }
        // the text of `<attribute name="widget">x</attribute>` and of `<field name="tag">x</field>` of a client action
        let kind = match (tag, node.attribute("name")) {
            ("attribute", Some("widget")) if scope.in_view_arch => XmlKind::FieldWidget,
            ("attribute", Some("js_class")) if scope.in_view_arch => XmlKind::JsClass,
            ("field", Some("tag")) if scope.record_model == Some("ir.actions.client") && node.parent_element().is_some_and(|parent| parent.has_tag_name("record")) => XmlKind::ClientTag,
            _ => return,
        };
        let Some(content) = self.content_of(node) else { return };
        if !self.wanted(&content) {
            return;
        }
        let text = &self.text[content.clone()];
        let lead = text.len() - text.trim_start().len();
        let range = if text.trim().is_empty() { content } else { content.start + lead..content.start + lead + text.trim().len() };
        let value = self.text[range.clone()].to_string();
        let mut site = context(session, kind, range, value);
        site.attribute_text = tag == "attribute";
        // the `<field name="tag">` is no field of a view
        if kind == XmlKind::ClientTag {
            site.field = None;
        }
        self.out.push(site);
    }

    /// The text between the start tag and the end tag of an element
    fn content_of(&self, node: Node<'_, '_>) -> Option<StdRange<usize>> {
        let whole = node.range();
        let from = node.attributes().map(|attribute| attribute.range_value().end + 1).max().unwrap_or(whole.start + 1 + node.tag_name().name().len());
        let start_end = self.text.get(from..whole.end)?.find('>')? + from;
        if self.text.as_bytes().get(start_end.checked_sub(1)?) == Some(&b'/') {
            return None;
        }
        let end = self.text.get(..whole.end)?.rfind("</")?;
        (start_end < end || start_end + 1 == end).then_some(start_end + 1..end)
    }
}

/// Whether the line of `offset` may hold a place of section 4: a cheap test before a file is read as XML
fn line_may_name_a_key(text: &str, offset: usize) -> bool {
    let offset = offset.min(text.len());
    let start = text.get(..offset).and_then(|before| before.rfind('\n')).map_or(0, |at| at + 1);
    let end = text.get(offset..).and_then(|after| after.find('\n')).map_or(text.len(), |at| offset + at);
    let line = text.get(start..end).unwrap_or_default();
    // a line without a tag is text content: `<field name="tag">` and its value on lines of their own
    !line.contains('<') || ["widget", "js_class", "examples", "tag", "name=", "owl-component"].iter().any(|word| line.contains(word))
}

/// The sites of a text: all, or the one at `offset`
fn xml_sites(session: &mut SessionInfo, text: &str, offset: Option<usize>, from_module: Option<crate::core::symbols::symbol_keys::ModuleKey>) -> Vec<XmlSite> {
    xml_sites_in(session, text, offset, from_module, false)
}

/// With `strict`, a text that does not parse has no sites (a report is never made from a repaired tree)
fn xml_sites_in(session: &mut SessionInfo, text: &str, offset: Option<usize>, from_module: Option<crate::core::symbols::symbol_keys::ModuleKey>, strict: bool) -> Vec<XmlSite> {
    let mut buffer = String::new();
    let Some(tree) = xml_repair::parse(text, &mut buffer) else { return vec![] };
    if strict && tree.repaired {
        return vec![];
    }
    let mut walk = Walk { offset, text: tree.text, original: text, open: &tree.open_values, out: vec![] };
    let root_scope = XmlScope { module: from_module, ..XmlScope::default() };
    let root = tree.document.root_element();
    let scope = root_scope.for_children(session, &root);
    let mut stack = vec![root];
    walk.sites_of(session, root, &root_scope, &[]);
    for child in root.children() {
        walk.visit(session, child, scope, &mut stack);
    }
    // a value that the repair changed is not the one of the file
    walk.out.into_iter().filter(|site| tree.open_values.iter().any(|open| open.value == site.range) || text.get(site.range.clone()) == tree.text.get(site.range.clone())).collect()
}

/// Whether the text has a word that a site starts with: `widget` before an `=`, `"widget"`, `<widget`, `js_class`
fn may_hold_a_site(text: &str) -> bool {
    ["\"widget\"", "'widget'", "<widget", "js_class"].iter().any(|word| text.contains(word))
        || text.match_indices("widget").any(|(at, word)| text[at + word.len()..].trim_start().starts_with('='))
}

/// OLS05079 and OLS05080 of an XML file (DESIGN-FG.md, F-2): the value of `widget`, of `<widget name>` and of `js_class`
/// that no module registers. Nothing for a text that does not parse, for a file that is neither in the workspace nor
/// open, for the libraries and the test code, for an empty value, and for a category whose keys are not all known.
pub fn validate_xml(session: &mut SessionInfo, path: &str, text: &str, module: crate::core::symbols::symbol_keys::ModuleKey, file: SymbolKey) -> Vec<Diag> {
    // a site is a `widget` or `js_class` attribute, a `<widget>`, or the attribute `<attribute name="widget">`: the word alone (in a text) is not
    if !may_hold_a_site(text) || is_test_path(path) || path.contains("/static/lib/") {
        return vec![];
    }
    if !SyncOdoo::is_in_workspace_or_entry(session, path) && !session.sync_odoo.opened_files.iter().any(|opened| opened == path) {
        return vec![];
    }
    let major = session.sync_odoo.version.major;
    let mut out = vec![];
    for site in xml_sites_in(session, text, None, Some(module), true) {
        if !matches!(site.kind, XmlKind::FieldWidget | XmlKind::ViewWidget | XmlKind::JsClass) || site.value.is_empty() {
            continue;
        }
        let mut candidates = site.candidates(major);
        if site.attribute_text && site.kind == XmlKind::FieldWidget {
            candidates.push(Candidate::Exact("view_widgets", site.value.clone()));
        }
        if site.card && major >= 20 && site.kind == XmlKind::FieldWidget {
            candidates.push(Candidate::Exact("fields", format!("kanban.{}", site.value)));
        }
        let mut known = false;
        for candidate in &candidates {
            let (category, key, suffix) = match candidate {
                Candidate::Exact(category, key) => (*category, key.as_str(), false),
                Candidate::Suffix(category, key) => (*category, key.as_str(), true),
            };
            let state = is_known(session, category, key, suffix);
            session.sync_odoo.key_users.note(category, key, suffix, state, file);
            if state != Known::Unknown {
                known = true;
                break;
            }
        }
        if known {
            continue;
        }
        let (code, categories): (DiagnosticCode, &[&str]) = match site.kind {
            XmlKind::JsClass => (DiagnosticCode::OLS05080, &["views"]),
            XmlKind::ViewWidget => (DiagnosticCode::OLS05079, &["view_widgets"]),
            _ => (DiagnosticCode::OLS05079, &["fields", "formatters", "view_widgets"]),
        };
        let names = categories.iter().flat_map(|category| key_names(session, category)).map(|name| name.rsplit('.').next().unwrap_or_default().to_string());
        out.extend(create_diag(session, code, &[&site.value], range_to_text_range(site.range.clone())).map(|diag| diag.with_suggestions(&site.value, names)));
    }
    out
}

/// OLS06004 of a JS file (DESIGN-FG.md, F-3): the string of `useService` and of `dependencies` that no module registers.
/// Nothing for a file that does not parse, one that is neither in the workspace nor open, the test code and the libraries.
pub fn validate_js(session: &mut SessionInfo, path: &str, file: SymbolKey) -> Vec<Diag> {
    if is_test_path(path) || path.contains("/static/lib/") || crate::core::js_utils::is_vendored_path(path) {
        return vec![];
    }
    if !SyncOdoo::is_in_workspace_or_entry(session, path) && !session.sync_odoo.opened_files.iter().any(|opened| opened == path) {
        return vec![];
    }
    let uses: Vec<(OYarn, TextRange)> = session.sync_odoo.js_registry.records_in_file(path)
        .filter(|record| matches!(record.op, JsKeyOp::UseService | JsKeyOp::Dependency) && !record.key.is_empty())
        .map(|record| (record.key.clone(), record.range)).collect();
    let mut out = vec![];
    for (key, range) in uses {
        let state = is_known(session, "services", &key, false);
        session.sync_odoo.key_users.note("services", &key, false, state, file);
        if state == Known::Unknown {
            let names = key_names(session, "services");
            out.extend(create_diag(session, DiagnosticCode::OLS06004, &[&key], range).map(|diag| diag.with_suggestions(&key, names)));
        }
    }
    out
}

struct XmlRequest {
    site: XmlSite,
    resolved: Option<Resolved>,
}

fn xml_request(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<XmlRequest> {
    let (path, site) = xml_request_unresolved(session, file_info, line, character)?;
    let major = session.sync_odoo.version.major;
    let resolved = resolve(session, &path, &site.candidates(major));
    Some(XmlRequest { site, resolved })
}

pub fn definition_xml(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<GotoDefinitionResponse> {
    let request = xml_request(session, file_info, line, character)?;
    let resolved = request.resolved?;
    let origin = session.file_mgr()[file_info].std_range_to_range(&request.site.range, session.sync_odoo.encoding);
    Some(GotoDefinitionResponse::Link(links(session, origin, &resolved.registrations)))
}

pub fn hover_xml(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Hover> {
    let request = xml_request(session, file_info, line, character)?;
    let resolved = request.resolved?;
    let origin = session.file_mgr()[file_info].std_range_to_range(&request.site.range, session.sync_odoo.encoding);
    Some(hover_of(&resolved.category, &resolved.key, &resolved.registrations, origin))
}

/// Find References from a key of an XML file
pub fn references_xml(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Vec<Location>> {
    let request = xml_request(session, file_info, line, character)?;
    let resolved = request.resolved?;
    references_of(session, &resolved.category, &resolved.key, true)
}

/// The key under the cursor of an XML file, for the load of the modules that name it
pub fn xml_key_at(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<(OYarn, OYarn)> {
    let request = xml_request(session, file_info, line, character)?;
    request.resolved.map(|resolved| (resolved.category, resolved.key))
}

/// The `.xml` files under `dir`
fn xml_files_under(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if entry.file_name().to_str() != Some("node_modules") {
                xml_files_under(&path, out);
            }
        } else if path.extension().and_then(|ext| ext.to_str()) == Some("xml") {
            out.push(path);
        }
    }
}

/// The uses of the service `key` in the OWL templates (`env.services.key`, `services["key"]`) of the loaded modules
fn template_references(session: &mut SessionInfo, key: &str) -> Vec<Location> {
    let mut files = vec![];
    for module in crate::features::references::ReferenceFeature::loaded_modules(session) {
        xml_files_under(&Path::new(&session.st()[module].path).join("static/src"), &mut files);
    }
    let encoding = session.sync_odoo.encoding;
    let dotted = format!("services.{key}");
    let mut found = vec![];
    for path in files {
        // an open file has the text of the editor
        let Some(text) = crate::features::owl_virtual::read_real_js(session, &path.sanitize()) else { continue };
        if !text.contains("services") || !text.contains(key) {
            continue;
        }
        let mut ranges = vec![];
        for (at, _) in text.match_indices(&dotted) {
            let end = at + dotted.len();
            let before_ok = text[..at].chars().next_back().is_none_or(|c| !is_word(c));
            let after_ok = text[end..].chars().next().is_none_or(|c| !is_word(c));
            if before_ok && after_ok {
                ranges.push(at + "services.".len()..end);
            }
        }
        for quote in ['"', '\'', '`'] {
            let indexed = format!("services[{quote}{key}{quote}]");
            for (at, _) in text.match_indices(&indexed) {
                ranges.push(at + "services[".len() + 1..at + indexed.len() - 2);
            }
        }
        for range in ranges {
            found.push(Location { uri: FileMgr::pathname2uri(&path.sanitize()), range: byte_range_to_lsp_range(&text, range, encoding) });
        }
    }
    found
}

/// The uses of `key` of `category` in the XML data files of the modules that are loaded
fn xml_references(session: &mut SessionInfo, category: &str, key: &str) -> Vec<Location> {
    let spelled = spellings(key);
    let mut files: Vec<(String, Option<crate::core::symbols::symbol_keys::ModuleKey>)> = vec![];
    for module in crate::features::references::ReferenceFeature::loaded_modules(session) {
        for file in session.st()[module].data_file_symbols().values().copied() {
            let path = session.st().file_path(file);
            if path.ends_with(".xml") {
                files.push((path.to_string(), Some(module)));
            }
        }
    }
    let major = session.sync_odoo.version.major;
    let mut found = vec![];
    for (path, module) in files {
        let Some(text) = session.file_mgr().get_file_info(&path).and_then(|info| session.file_mgr()[info].text_document().map(|d| d.contents().to_string()))
            .or_else(|| crate::utils::read_source(&path).ok()) else { continue };
        if !spelled.iter().any(|spelling| text.contains(spelling.as_str())) {
            continue;
        }
        for site in xml_sites(session, &text, None, module) {
            let Some(resolved) = resolve(session, &path, &site.candidates(major)) else { continue };
            if resolved.category.as_str() == category && resolved.key.as_str() == key {
                found.push(Location { uri: FileMgr::pathname2uri(&path), range: byte_range_to_lsp_range(&text, site.range.clone(), session.sync_odoo.encoding) });
            }
        }
    }
    found
}

// ————— completion in XML —————

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Whether the field `name` of `model` is of one of the types `supported` (`char`, `many2one`...)
fn field_has_type(session: &mut SessionInfo, model: &str, name: &str, supported: &[OYarn], cache: &mut HashMap<String, bool>) -> bool {
    supported.iter().any(|supported| {
        let class = capitalized(supported.as_str());
        *cache.entry(class.clone()).or_insert_with(|| {
            XmlAstUtils::resolve_member_on_model(session, model, name, None, false).into_iter().any(|symbol| {
                matches!(symbol, SymbolKey::Variable(_)) && crate::core::symbols::storage::SymbolTable::is_specific_field(session, symbol, &[class.as_str()])
            })
        })
    })
}

pub fn completion_xml(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<CompletionList> {
    let request = xml_request_unresolved(session, file_info, line, character)?;
    let (path, site) = (request.0, request.1);
    let major = session.sync_odoo.version.major;
    let prefixes = requester_prefixes(session, &path);
    let scope = prefixes.as_deref().map_or(Scope::Anywhere, Scope::Under);
    let category = match site.kind {
        XmlKind::ViewWidget => "view_widgets",
        XmlKind::JsClass => "views",
        XmlKind::ClientTag => "actions",
        XmlKind::KanbanExamples => "kanban_examples",
        XmlKind::OwlComponent => "public_components",
        XmlKind::FieldWidget => "fields",
    };
    let view = site.view_prefix(major);
    let formatters = matches!(view.as_deref(), Some("pivot" | "graph"));
    let found: Vec<(String, Vec<OYarn>)> = {
        let mgr = &session.sync_odoo.js_registry;
        let category = if site.kind == XmlKind::FieldWidget && formatters { "formatters" } else { category };
        mgr.keys(session, category, scope, false).into_iter()
            .map(|f| (f.record.key.to_string(), f.record.value.as_ref().map(|v| v.supported_types.clone()).unwrap_or_default()))
            .collect()
    };
    // `list.x` is offered as `x` in a list; a prefix is stripped only if it is a view type or a `js_class`
    let known: HashSet<String> = if site.kind == XmlKind::FieldWidget && !formatters {
        let mgr = &session.sync_odoo.js_registry;
        let mut known: HashSet<String> = VIEW_ELEMENTS.iter().map(|view| view.to_string()).collect();
        known.extend(mgr.keys(session, "views", Scope::Anywhere, true).into_iter().map(|f| f.record.key.to_string()));
        known
    } else {
        HashSet::default()
    };
    let mut cache = HashMap::default();
    let mut seen: HashSet<String> = HashSet::default();
    let mut items = vec![];
    let range = session.file_mgr()[file_info].std_range_to_range(&site.range, session.sync_odoo.encoding);
    for (key, supported) in found {
        let label = if known.is_empty() {
            key.clone()
        } else {
            let prefix = known.iter().filter(|prefix| key.starts_with(&format!("{prefix}."))).max_by_key(|prefix| prefix.len());
            match prefix {
                None => key.clone(),
                Some(prefix) if Some(prefix.as_str()) == view.as_deref() || Some(prefix.as_str()) == site.js_class.as_deref() => key[prefix.len() + 1..].to_string(),
                Some(_) => continue,
            }
        };
        if !seen.insert(label.clone()) {
            continue;
        }
        let fits = match (&site.field, supported.is_empty()) {
            (Some((name, model)), false) => field_has_type(session, model.as_str(), name, &supported, &mut cache),
            _ => true,
        };
        items.push(CompletionItem {
            kind: Some(CompletionItemKind::VALUE),
            sort_text: Some(format!("{}_{label}", if fits { "0" } else { "1" })),
            text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: label.clone() })),
            label,
            ..CompletionItem::default()
        });
    }
    if items.is_empty() {
        return None;
    }
    Some(CompletionList { is_incomplete: false, items })
}

fn xml_request_unresolved(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<(String, XmlSite)> {
    let file = &session.file_mgr()[file_info];
    if !matches!(file.file_info_ast.ast, Ast::XmlAst) {
        return None;
    }
    let path = file.uri.clone();
    let offset = file.position_to_offset(line, character, session.sync_odoo.encoding);
    let text = file.text_document()?.contents().to_string();
    if !line_may_name_a_key(&text, offset) {
        return None;
    }
    let module = owner_of_path(session, Path::new(&path));
    let site = xml_sites(session, &text, Some(offset), module).into_iter().next()?;
    Some((path, site))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_string_is_open_after_its_quote_on_the_line() {
        let text = "  useService(\"or";
        assert_eq!(open_string(text, text.len()), Some((13, '"')));
        let closed = "  useService(\"orm\", x";
        assert_eq!(open_string(closed, closed.len()), None);
        let second = "  useService(\"orm\", \"";
        assert_eq!(open_string(second, second.len()), Some((20, '"')));
        assert_eq!(open_string("a\nb(\"x\"\nc(\"", 11), Some((10, '"')));
        assert_eq!(open_string("// useService(\"", 15), None);
        assert_eq!(open_string("f('a\\'b", 7), Some((2, '\'')));
    }

    #[test]
    fn the_string_ends_at_its_closing_quote_on_the_line_else_at_the_caret() {
        let text = "useService(\"keys.dotted\");";
        assert_eq!(string_end(text, 12, 17, '"', false), (23, false));
        let open = "useService(\"keys.\n";
        assert_eq!(string_end(open, 12, 17, '"', false), (17, false));
        // in a list, a comma before the next quote: that quote is the next element's
        let list = "dependencies: [\"orm\", \", \"ui\"]";
        assert_eq!(string_end(list, 23, 23, '"', true), (23, true));
        assert_eq!(string_end(list, 23, 23, '"', false), (25, false));
    }

    #[test]
    fn the_context_of_a_string() {
        assert_eq!(key_context("const x = useService("), Some(KeyContext::Services));
        assert_eq!(key_context("getService ("), Some(KeyContext::Services));
        assert_eq!(key_context("registry.category(\"services\").get("), Some(KeyContext::Keys(Receiver::Names(names(&["services"])))));
        assert_eq!(key_context("registry.category(\"a\").category('b').contains("), Some(KeyContext::Keys(Receiver::Names(names(&["a", "b"])))));
        assert_eq!(key_context("  fieldRegistry.remove("), Some(KeyContext::Keys(Receiver::Constant("fieldRegistry".into(), vec![]))));
        assert_eq!(key_context("keysRegistry.category(\"sub\").get("), Some(KeyContext::Keys(Receiver::Constant("keysRegistry".into(), names(&["sub"])))));
        assert_eq!(key_context("registry.category("), Some(KeyContext::Categories(Receiver::Names(vec![]))));
        assert_eq!(key_context("registry.category(\"keys_cat\").category("), Some(KeyContext::Categories(Receiver::Names(names(&["keys_cat"])))));
    }

    #[test]
    fn the_strings_of_a_list_of_services() {
        assert_eq!(key_context("const svc = {\n    dependencies: [\n        \"keys_alpha\",\n        "), Some(KeyContext::ServiceList));
        assert_eq!(key_context("dependencies: ["), Some(KeyContext::ServiceList));
        assert_eq!(key_context("static services = ["), Some(KeyContext::ServiceList));
        assert_eq!(key_context("X.services = [\"a\", 'b', "), Some(KeyContext::ServiceList));
        assert_eq!(key_context("static other = ["), None);
        // the plugins of the editor: `static dependencies` names other plugins
        assert_eq!(key_context("static dependencies = ["), None);
        assert_eq!(key_context("static dependencies = [\"history\", "), None);
    }

    #[test]
    fn no_key_where_a_string_is_a_new_name_or_a_plain_value() {
        assert_eq!(key_context("registry.category(\"services\").add("), None);
        assert_eq!(key_context("const s = "), None);
        assert_eq!(key_context("useService(\"orm\", "), None);
        assert_eq!(key_context("foo.bar("), None);
    }

    #[test]
    fn only_a_line_with_a_place_of_section_4_is_read() {
        let text = "<a>\n  <field name=\"x\" widget=\"y\"/>\n  <div class=\"z\"/>\n</a>";
        assert!(line_may_name_a_key(text, text.find("widget").unwrap()));
        assert!(!line_may_name_a_key(text, text.find("class").unwrap()));
        assert!(!line_may_name_a_key(text, text.len() + 10));
    }

    #[test]
    fn the_spellings_of_a_compound_key() {
        assert_eq!(spellings("list.x"), ["list.x", "x"]);
        assert_eq!(spellings("a.b.c"), ["a.b.c", "b.c", "c"]);
        assert_eq!(spellings("plain"), ["plain"]);
    }

    #[test]
    fn needles_are_quoted() {
        let found = needles("services", "orm");
        assert!(found.contains(&"\"orm\"".to_string()) && found.contains(&"services.orm".to_string()) && found.contains(&">orm<".to_string()));
        assert!(!found.contains(&"orm".to_string()));
        assert!(!needles("fields", "x").iter().any(|n| n.starts_with("services.")));
    }

    #[test]
    fn a_widget_is_looked_up_by_the_prefixes_odoo_tries() {
        let site = |view: Option<&str>, js_class: Option<&str>, card: bool| XmlSite {
            range: 0..0, value: "x".into(), kind: XmlKind::FieldWidget, view_type: view.map(str::to_string), js_class: js_class.map(str::to_string), card, field: None, attribute_text: false,
        };
        let keys = |site: &XmlSite, major| site.candidates(major).into_iter().map(|c| match c {
            Candidate::Exact(category, key) => format!("{category}:{key}"),
            Candidate::Suffix(category, key) => format!("{category}:*.{key}"),
        }).collect::<Vec<_>>();
        assert_eq!(keys(&site(Some("form"), None, false), 18), ["fields:form.x", "fields:x"]);
        assert_eq!(keys(&site(Some("list"), Some("jc"), false), 18), ["fields:jc.x", "fields:list.x", "fields:x"]);
        assert_eq!(keys(&site(Some("kanban"), None, true), 20), ["fields:card.x", "fields:x"]);
        assert_eq!(keys(&site(Some("kanban"), None, true), 18), ["fields:kanban.x", "fields:x"]);
        assert_eq!(keys(&site(Some("kanban"), None, false), 20), ["fields:kanban.x", "fields:x"]);
        assert_eq!(keys(&site(Some("pivot"), None, false), 18), ["formatters:x"]);
        assert_eq!(keys(&site(Some("graph"), None, false), 18), ["formatters:x"]);
        assert_eq!(keys(&site(None, None, false), 18), ["fields:x", "fields:*.x", "formatters:x"]);
        let mut empty = site(Some("form"), None, false);
        empty.value.clear();
        assert!(empty.candidates(18).is_empty());
    }
}

// ————————————————————————————————————————————— Python —————————————————————————————————————————————

/// A registry key a Python file names as a string: the tour of `start_tour("/url", "name")` (or `tour_name="name"`), the `tag` of
/// a dict that is an `ir.actions.client`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PySite {
    pub category: &'static str,
    pub key: String,
    /// The text of the key, in bytes, without quotes
    pub range: StdRange<usize>,
}

/// The sites of a parsed Python file
struct PySites<'t> {
    text: &'t str,
    found: Vec<PySite>,
}

impl PySites<'_> {
    fn string(&mut self, category: &'static str, expr: &ruff_python_ast::Expr) {
        use ruff_text_size::Ranged;
        let ruff_python_ast::Expr::StringLiteral(string) = expr else { return };
        let (start, end) = (usize::from(string.range().start()), usize::from(string.range().end()));
        let Some(source) = self.text.get(start..end) else { return };
        // a plain string, one part, with quotes of one kind: `"x"`, `'x'`, `"""x"""`
        let Some(quote_at) = source.find(['"', '\'']) else { return };
        let quote = &source[quote_at..=quote_at];
        let length = if source[quote_at..].starts_with(&quote.repeat(3)) { 3 } else { 1 };
        let (from, to) = (start + quote_at + length, end.saturating_sub(length));
        if string.value.is_implicit_concatenated() || from > to || !source.ends_with(quote) {
            return;
        }
        self.found.push(PySite { category, key: string.value.to_str().to_string(), range: from..to });
    }
}

impl<'a> ruff_python_ast::visitor::Visitor<'a> for PySites<'_> {
    fn visit_expr(&mut self, expr: &'a ruff_python_ast::Expr) {
        use ruff_python_ast::Expr;
        match expr {
            Expr::Call(call) => {
                let named = match &*call.func {
                    Expr::Attribute(attribute) => attribute.attr.as_str() == "start_tour",
                    Expr::Name(name) => name.id.as_str() == "start_tour",
                    _ => false,
                };
                if named {
                    if let Some(tour) = call.arguments.args.get(1) {
                        self.string("web_tour.tours", tour);
                    }
                    for keyword in call.arguments.keywords.iter() {
                        if keyword.arg.as_ref().is_some_and(|arg| arg.as_str() == "tour_name") {
                            self.string("web_tour.tours", &keyword.value);
                        }
                    }
                }
            }
            Expr::Dict(dict) => {
                let value_of = |name: &str| dict.items.iter().find_map(|item| match &item.key {
                    Some(Expr::StringLiteral(key)) if key.value.to_str() == name => Some(&item.value),
                    _ => None,
                });
                let client = matches!(value_of("type"), Some(Expr::StringLiteral(value)) if value.value.to_str() == "ir.actions.client");
                if client && let Some(tag) = value_of("tag") {
                    self.string("actions", tag);
                }
            }
            _ => {}
        }
        ruff_python_ast::visitor::walk_expr(self, expr);
    }
}

/// The registry keys that the Python `text` names
pub fn python_sites(text: &str) -> Vec<PySite> {
    use ruff_python_ast::visitor::Visitor;
    let parsed = ruff_python_parser::parse_unchecked_source(text, ruff_python_ast::PySourceType::Python);
    let mut sites = PySites { text, found: vec![] };
    sites.visit_body(&parsed.syntax().body);
    sites.found
}

/// The key of a Python file at the cursor, and the text of the file
fn python_site_at(session: &SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<(String, String, PySite)> {
    let file = &session.file_mgr()[file_info];
    file.file_info_ast.ast.as_py_ast()?;
    let offset = file.position_to_offset(line, character, session.sync_odoo.encoding);
    let text = file.text_document()?.contents().to_string();
    if !text.contains("start_tour") && !text.contains("ir.actions.client") {
        return None;
    }
    let site = python_sites(&text).into_iter().find(|site| site.range.start <= offset && offset <= site.range.end)?;
    Some((file.uri.clone(), text, site))
}

pub fn definition_python(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<GotoDefinitionResponse> {
    let (path, text, site) = python_site_at(session, file_info, line, character)?;
    let found = registrations(session, &path, site.category, &site.key);
    if found.is_empty() {
        return None;
    }
    let origin = byte_range_to_lsp_range(&text, site.range, session.sync_odoo.encoding);
    Some(GotoDefinitionResponse::Link(links(session, origin, &found)))
}

pub fn hover_python(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Hover> {
    let (path, text, site) = python_site_at(session, file_info, line, character)?;
    let found = registrations(session, &path, site.category, &site.key);
    if found.is_empty() {
        return None;
    }
    let origin = byte_range_to_lsp_range(&text, site.range, session.sync_odoo.encoding);
    Some(hover_of(site.category, &site.key, &found, origin))
}

/// The key under the cursor of a Python file, for the load of the modules that name it
pub fn python_key_at(session: &SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<(OYarn, OYarn)> {
    python_site_at(session, file_info, line, character).map(|(_, _, site)| (y(site.category), y(&site.key)))
}

pub fn references_python(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<Vec<Location>> {
    let (_, _, site) = python_site_at(session, file_info, line, character)?;
    references_of(session, site.category, &site.key, true)
}

/// The places of the Python files of the loaded modules that name `key` of `category`
fn python_uses(session: &mut SessionInfo, category: &str, key: &str) -> Vec<Location> {
    let needle = key;
    let modules = crate::features::references::ReferenceFeature::loaded_modules(session);
    let dirs: Vec<String> = modules.into_iter().map(|module| session.st()[module].path.clone()).collect();
    let mut found = vec![];
    for dir in dirs {
        for path in crate::core::module_index::python_files(Path::new(&dir)) {
            let path = path.sanitize();
            let Some(text) = session.file_mgr().get_file_info(&path).and_then(|info| session.file_mgr()[info].text_document().map(|d| d.contents().to_string()))
                .or_else(|| crate::utils::read_source(&path).ok()) else { continue };
            if !text.contains(needle) || !(text.contains("start_tour") || text.contains("ir.actions.client")) {
                continue;
            }
            for site in python_sites(&text) {
                if site.category == category && site.key == key {
                    found.push(Location { uri: FileMgr::pathname2uri(&path), range: byte_range_to_lsp_range(&text, site.range, session.sync_odoo.encoding) });
                }
            }
        }
    }
    found
}

/// The keys of the category the string at the cursor of a Python file names: the tours of `start_tour`, the tags of a client action
pub fn completion_python(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<CompletionList> {
    let (path, text, site) = python_site_at(session, file_info, line, character)?;
    let prefixes = requester_prefixes(session, &path);
    let scope = prefixes.as_deref().map_or(Scope::Anywhere, Scope::Under);
    // the tours live in `static/tests`; the client actions of the test files are not offered
    let labels: Vec<String> = session.sync_odoo.js_registry.keys(session, site.category, scope, site.category == "web_tour.tours").into_iter().map(|found| found.record.key.to_string()).collect();
    if labels.is_empty() {
        return None;
    }
    let range = byte_range_to_lsp_range(&text, site.range, session.sync_odoo.encoding);
    let items = labels.into_iter().map(|label| CompletionItem {
        kind: Some(CompletionItemKind::VALUE),
        text_edit: Some(CompletionTextEdit::Edit(TextEdit { range, new_text: label.clone() })),
        label,
        ..CompletionItem::default()
    }).collect();
    Some(CompletionList { is_incomplete: false, items })
}
