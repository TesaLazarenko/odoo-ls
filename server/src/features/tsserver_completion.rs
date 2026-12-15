use lsp_types::{CompletionItem, CompletionItemKind, TextEdit};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::debug;

use crate::utils::{HashMap, HashSet};

/// Round-trip payload stashed in `CompletionItem.data` of every item, whose signature, docs
/// and (for auto-imports) import statement only come back from a `completionItem/resolve`
/// of TypeScript. TypeScript re-locates the entry from its own opaque `data` (file, offset,
/// name, auto-import), so all of it must survive the trip through the client (`data` is
/// opaque to the client — handed back untouched).
#[derive(Debug, Serialize, Deserialize)]
pub struct TsCompletionResolveData {
    pub file: String,
    /// 0-based, as originally sent to [`TsServerBridge::completion_list_for_content`].
    pub line: u32,
    pub character: u32,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The `data` member of the item TypeScript produced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// The parts of a `completionItem/resolve` answer of TypeScript an LSP `completionItem/resolve` can use.
#[derive(Debug, Default)]
pub struct TsCompletionDetails {
    pub detail: Option<String>,
    /// As TypeScript sent it: markdown stays markdown.
    pub documentation: Option<lsp_types::Documentation>,
    /// Edits in the *requested* file only (an auto-import's `import … from "…";` line).
    pub additional_text_edits: Vec<TextEdit>,
}

/// Our item for an item of the completion list of TypeScript (already an LSP `CompletionItem`): the
/// kind is mapped (see [`ts_item_kind`]), and the resolve data of ours wraps the `data` of TypeScript.
/// `None` for an item that is not readable.
pub fn ts_item_to_completion_item(raw: &Value, file_path: &str, line: u32, character: u32) -> Option<CompletionItem> {
    let mut item: CompletionItem = match serde_json::from_value(raw.clone()) {
        Ok(item) => item,
        Err(err) => {
            debug!("TypeScript: unreadable completion item {}: {}", raw, err);
            return None;
        }
    };
    item.kind = Some(ts_item_kind(item.kind));
    // An optional member is labelled `total?` (and inserted as `total`); the label is its name, as it was with tsserver.
    if let Some(name) = raw.pointer("/data/name").and_then(Value::as_str)
        && item.label.strip_suffix('?') == Some(name)
    {
        item.label = name.to_string();
    }
    item.data = serde_json::to_value(TsCompletionResolveData {
        file: file_path.to_string(),
        line,
        character,
        name: item.label.clone(),
        source: raw.pointer("/data/source").and_then(Value::as_str).map(str::to_string),
        data: raw.get("data").cloned(),
    }).ok();
    Some(item)
}

/// TypeScript 7 answers with LSP kinds that carry no more than the old `ScriptElementKind`: a property is a
/// `Field`, and an alias (an import) is `Text`, which clients render as a word suggestion.
fn ts_item_kind(kind: Option<CompletionItemKind>) -> CompletionItemKind {
    match kind {
        Some(CompletionItemKind::FIELD) => CompletionItemKind::PROPERTY,
        Some(CompletionItemKind::TEXT) | None => CompletionItemKind::VARIABLE,
        Some(kind) => kind,
    }
}

/// The module specifier an item would import from, `None` for an item that imports nothing
/// (locals, members, ambient globals).
fn import_specifier(item: &Value) -> Option<&str> {
    item.pointer("/data/autoImport/moduleSpecifier").and_then(Value::as_str)
}

/// Whether an item imports something (an auto-import).
pub fn is_auto_import(item: &Value) -> bool {
    import_specifier(item).is_some()
}

/// Entries with import must be both importable by Odoo and within `module_scope` (None disables filter).
/// TypeScript names no target file of an auto-import, only the specifier it would write; the target is derived
/// from it (see [`specifier_target`]).
///
/// A bare specifier no alias covers is kept only when it names an ambient module (`declare module "name"`) of the
/// project: TypeScript offers the exports of a package of `node_modules` the same way, and Odoo's loader cannot
/// resolve those.
pub fn is_valid_completion_entry(entry: &Value, file_path: &str, project_paths: &HashMap<String, Vec<String>>, ambient_modules: &HashSet<String>, module_scope: Option<&[String]>) -> bool {
    let Some(specifier) = import_specifier(entry) else {
        // Entries importing nothing — locals, members — are always valid.
        return true;
    };
    let Some(target) = specifier_target(specifier, file_path, project_paths) else {
        // Not covered by any alias nor relative: only an ambient module is a name the loader knows.
        return ambient_modules.contains(specifier);
    };
    // Is it a real file? (not a owl shim like cat.__ols_shim__.js)
    if crate::features::owl_virtual::is_owl_artifact_path(&format!("{target}.js")) {
        return false;
    }
    // Is valid path for odoo module loader?
    if !is_aliasable_import(&target, project_paths) {
        return false;
    }
    // Can the target be imported from this module?
    if let Some(prefixes) = module_scope {
        return is_in_dependency_scope(&target, prefixes)
    };
    true
}

/// `path` without `.` and `..` components.
fn normalize_path(path: &str) -> String {
    let mut parts: Vec<&str> = vec![];
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => { parts.pop(); }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The file (without its extension) an import `specifier` written in `file_path` stands for:
/// relative to the file, or the target of the longest alias of `paths` matching it. `None` when nothing covers it.
fn specifier_target(specifier: &str, file_path: &str, paths: &HashMap<String, Vec<String>>) -> Option<String> {
    if specifier.starts_with('.') {
        let dir = file_path.rsplit_once('/').map_or("", |(dir, _)| dir);
        return Some(normalize_path(&format!("{dir}/{specifier}")));
    }
    let mut best: Option<(usize, String)> = None;
    for (key, targets) in paths {
        let target = match key.split_once('*') {
            Some((prefix, suffix)) => {
                let Some(captured) = specifier.strip_prefix(prefix).and_then(|rest| rest.strip_suffix(suffix)) else { continue };
                let Some(pattern) = targets.first() else { continue };
                (prefix.len(), pattern.replace('*', captured))
            }
            None if key == specifier => {
                let Some(target) = targets.first() else { continue };
                (key.len(), target.clone())
            }
            None => continue,
        };
        if best.as_ref().is_none_or(|(len, _)| target.0 > *len) {
            best = Some(target);
        }
    }
    best.map(|(_, target)| normalize_path(&target))
}

/// Whether the import of `target` (a path without extension) is one Odoo can resolve: one an alias of the project
/// covers. TypeScript has no way to say "this symbol is unreachable": for a target no alias covers it falls back
/// to a relative path, which Odoo's loader rejects.
fn is_aliasable_import(target: &str, paths: &HashMap<String, Vec<String>>) -> bool {
    paths.values().flatten().any(|pattern| match pattern.split_once('*') {
        Some((prefix, suffix)) => target.starts_with(prefix) && (suffix.is_empty() || target.ends_with(suffix)),
        None => target == pattern || pattern.rsplit_once('.').is_some_and(|(stem, _)| stem == target),
    })
}

/// Whether a completion entry's target is a module the editing file is allowed to import from.
/// `prefixes` are the directories of the allowed modules (see [`crate::core::js_module_scope`]).
fn is_in_dependency_scope(file_name: &str, prefixes: &[String]) -> bool {
    prefixes.iter().any(|prefix| file_name.starts_with(prefix))
}

/// The parts of the answer to a `completionItem/resolve` of TypeScript our resolve can use: its signature
/// (`detail`), its docs, and the auto-import edit (`additionalTextEdits`, only those in `file_path`: LSP
/// edits cannot touch other files).
pub fn response_to_completion_details(result: &Value) -> Option<TsCompletionDetails> {
    let item: CompletionItem = serde_json::from_value(result.clone()).ok()?;
    let documentation = item.documentation.filter(|doc| match doc {
        lsp_types::Documentation::String(text) => !text.is_empty(),
        lsp_types::Documentation::MarkupContent(markup) => !markup.value.is_empty(),
    });
    Some(TsCompletionDetails {
        detail: item.detail.filter(|detail| !detail.is_empty()),
        documentation,
        additional_text_edits: item.additional_text_edits.unwrap_or_default(),
    })
}

#[cfg(test)]
mod tests {
    use lsp_types::{CompletionTextEdit, Position, Range};
    use serde_json::json;

    use crate::S;

    use super::*;

    /// Shape of the answer of TypeScript 7 for `import { Domai|` (probed against `@web/core/domain`).
    fn import_statement_entry() -> Value {
        json!({
            "label": "Domain",
            "kind": 7,
            "sortText": "11",
            "filterText": "import { Domain } from \"@web/core/domain\";",
            "labelDetails": { "description": "@web/core/domain" },
            "textEdit": {
                "newText": "import { Domain } from \"@web/core/domain\";",
                "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 14 } }
            },
            "data": { "fileName": "/a/b.js", "position": 14, "name": "Domain", "source": "@web/core/domain",
                "autoImport": { "moduleSpecifier": "@web/core/domain", "name": "Domain" } }
        })
    }

    /// Shape of the answer for a bare `Domai|` in a code body: the import edit comes with the resolve.
    fn auto_import_entry() -> Value {
        json!({
            "label": "Domain",
            "kind": 7,
            "sortText": "16",
            "labelDetails": { "description": "@web/core/domain" },
            "data": { "fileName": "/a/b.js", "position": 23, "name": "Domain", "source": "@web/core/domain",
                "autoImport": { "moduleSpecifier": "@web/core/domain", "name": "Domain" } }
        })
    }

    #[test]
    fn import_statement_entry_keeps_its_text_edit() {
        let item = ts_item_to_completion_item(&import_statement_entry(), "/a/b.js", 0, 14).unwrap();

        assert_eq!(item.label, "Domain");
        assert_eq!(item.kind, Some(CompletionItemKind::CLASS));
        assert_eq!(item.sort_text.as_deref(), Some("11"));
        let Some(CompletionTextEdit::Edit(edit)) = item.text_edit else {
            panic!("expected a text edit");
        };
        assert_eq!(edit.range, Range::new(Position::new(0, 0), Position::new(0, 14)));
        assert_eq!(edit.new_text, "import { Domain } from \"@web/core/domain\";");
        assert_eq!(item.label_details.and_then(|d| d.description).as_deref(), Some("@web/core/domain"));
    }

    #[test]
    fn auto_import_entry_carries_resolve_data() {
        let item = ts_item_to_completion_item(&auto_import_entry(), "/a/b.js", 23, 5).unwrap();

        assert!(item.text_edit.is_none());
        let resolve: TsCompletionResolveData =
            serde_json::from_value(item.data.expect("auto-imports must be resolvable")).unwrap();
        assert_eq!(resolve.file, "/a/b.js");
        assert_eq!((resolve.line, resolve.character), (23, 5));
        assert_eq!(resolve.name, "Domain");
        assert_eq!(resolve.source.as_deref(), Some("@web/core/domain"));
        // the handle of TypeScript must survive the trip through the client
        assert_eq!(resolve.data.unwrap()["autoImport"]["moduleSpecifier"], "@web/core/domain");
    }

    #[test]
    fn kinds_follow_the_old_mapping() {
        assert_eq!(ts_item_kind(Some(CompletionItemKind::FIELD)), CompletionItemKind::PROPERTY);
        assert_eq!(ts_item_kind(Some(CompletionItemKind::TEXT)), CompletionItemKind::VARIABLE);
        assert_eq!(ts_item_kind(None), CompletionItemKind::VARIABLE);
        assert_eq!(ts_item_kind(Some(CompletionItemKind::METHOD)), CompletionItemKind::METHOD);
    }

    /// The `paths` map of the project, for a workspace holding `web` and `mail`.
    fn odoo_paths() -> HashMap<String, Vec<String>> {
        [
            (S!("@web/*"), vec![S!("/odoo/addons/web/static/src/*")]),
            (S!("@web/../tests/*"), vec![S!("/odoo/addons/web/static/tests/*")]),
            (S!("@odoo/hoot"), vec![S!("/odoo/addons/web/static/lib/hoot/hoot.js")]),
            (S!("@mail/*"), vec![S!("/odoo/addons/mail/static/src/*")]),
        ].into_iter().collect()
    }

    #[test]
    fn specifier_stands_for_a_file() {
        let paths = odoo_paths();
        let from = "/odoo/addons/web/static/src/core/a.js";
        assert_eq!(specifier_target("@web/core/domain", from, &paths).as_deref(), Some("/odoo/addons/web/static/src/core/domain"));
        assert_eq!(specifier_target("@web/../lib/ace/ace", from, &paths).as_deref(), Some("/odoo/addons/web/static/lib/ace/ace"));
        assert_eq!(specifier_target("@odoo/hoot", from, &paths).as_deref(), Some("/odoo/addons/web/static/lib/hoot/hoot.js"));
        assert_eq!(specifier_target("./domain", from, &paths).as_deref(), Some("/odoo/addons/web/static/src/core/domain"));
        assert_eq!(specifier_target("../utils/x", from, &paths).as_deref(), Some("/odoo/addons/web/static/src/utils/x"));
        assert_eq!(specifier_target("some_ambient", from, &paths), None);
    }

    #[test]
    fn only_entries_odoo_can_import_are_offered() {
        let paths = odoo_paths();

        assert!(is_aliasable_import("/odoo/addons/web/static/src/core/domain", &paths));
        assert!(is_aliasable_import("/odoo/addons/web/static/tests/helpers", &paths));
        // `static/lib` gets no glob, so only the exact key `add_lib_paths` built covers it.
        assert!(is_aliasable_import("/odoo/addons/web/static/lib/hoot/hoot", &paths));
        // A vendored lib with no `@odoo-module` header gets no key at all
        assert!(!is_aliasable_import("/odoo/addons/web/static/lib/ace/ace", &paths));
    }

    #[test]
    fn only_entries_from_the_dependency_closure_are_offered() {
        let prefixes = [S!("/odoo/addons/web/"), S!("/odoo/addons/sale/")];
        let scope = &prefixes[..];

        assert!(is_in_dependency_scope("/odoo/addons/web/static/src/core/domain", scope));
        assert!(!is_in_dependency_scope("/odoo/addons/mail/static/src/core/store", scope));
        // A prefix is a directory, so `sale` must not claim `sale_stock`.
        assert!(!is_in_dependency_scope("/odoo/addons/sale_stock/static/src/thing", scope));
    }

    #[test]
    fn an_entry_is_valid_only_if_it_passes_all_filters() {
        let paths = odoo_paths();
        let prefixes = [S!("/odoo/addons/web/")];
        let scope = Some(&prefixes[..]);
        let from = "/odoo/addons/web/static/src/core/a.js";
        let importing = |specifier: &str| json!({ "label": "x", "data": { "autoImport": { "moduleSpecifier": specifier } } });
        let ambient: HashSet<String> = [S!("some_ambient")].into_iter().collect();

        assert!(is_valid_completion_entry(&importing("@web/core/domain"), from, &paths, &ambient, scope));
        // Aliasable, but outside the closure of the editing file.
        assert!(!is_valid_completion_entry(&importing("@mail/core/store"), from, &paths, &ambient, scope));
        // In the closure, but no alias covers it.
        assert!(!is_valid_completion_entry(&importing("@web/../lib/ace/ace"), from, &paths, &ambient, scope));
        assert!(is_valid_completion_entry(&importing("@mail/core/store"), from, &paths, &ambient, None));
        // A local or a member imports nothing and is always offerable.
        assert!(is_valid_completion_entry(&json!({ "label": "rowCount" }), from, &paths, &ambient, scope));
        // A module of the project declared ambient, and a package no alias nor declaration covers
        assert!(is_valid_completion_entry(&importing("some_ambient"), from, &paths, &ambient, scope));
        assert!(!is_valid_completion_entry(&importing("some_package"), from, &paths, &ambient, scope));
        assert!(!is_valid_completion_entry(&importing("@web/core/domain.__ols_shim__"), from, &paths, &ambient, scope));
    }

    #[test]
    fn resolve_answer_gives_detail_docs_and_edits() {
        let answer = json!({
            "label": "Domain",
            "detail": "Add import from \"@web/core/domain\"\nclass Domain",
            "documentation": { "kind": "markdown", "value": "docs" },
            "additionalTextEdits": [{ "range": { "start": { "line": 3, "character": 0 }, "end": { "line": 3, "character": 0 } }, "newText": "import { Domain } from \"@web/core/domain\";\n" }]
        });
        let details = response_to_completion_details(&answer).unwrap();
        assert_eq!(details.documentation, Some(lsp_types::Documentation::MarkupContent(lsp_types::MarkupContent { kind: lsp_types::MarkupKind::Markdown, value: "docs".to_string() })));
        assert!(details.detail.unwrap().contains("class Domain"));
        assert_eq!(details.additional_text_edits.len(), 1);
        assert_eq!(details.additional_text_edits[0].range, Range::new(Position::new(3, 0), Position::new(3, 0)));
    }
}
