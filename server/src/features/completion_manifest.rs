//! Completion in a `__manifest__.py`: the modules of `depends`, the files of `data`, `demo` and the other lists of paths
//! (relative to the module), the bundles and the files of `assets` (relative to the addons folder), and the keys.

use std::collections::BTreeSet;
use std::path::Path;

use lsp_types::{CompletionItem, CompletionItemKind, CompletionList, CompletionTextEdit, TextEdit};
use ruff_python_ast::{Expr, ExprStringLiteral, Stmt};
use ruff_text_size::Ranged;

use crate::core::file_mgr::FileInfoKey;
use crate::features::document_link::MODULE_PATHS;
use crate::features::owl_virtual::byte_range_to_lsp_range;
use crate::threads::SessionInfo;

/// The bundles Odoo defines, which the manifests of the modules add files to.
const BUNDLES: &[&str] = &[
    "web.assets_backend", "web.assets_backend_lazy", "web.assets_frontend", "web.assets_frontend_lazy", "web.assets_common",
    "web.assets_web", "web.assets_web_dark", "web.assets_tests", "web.assets_emoji", "web.assets_unit_tests",
    "web.assets_unit_tests_setup", "web.report_assets_common", "web.report_assets_pdf", "web.qunit_suite_tests",
    "web.qunit_mobile_suite_tests", "web.tests_assets", "web._assets_primary_variables", "web._assets_secondary_variables",
    "web._assets_helpers", "web._assets_bootstrap", "web._assets_core", "web._assets_backend_helpers",
    "web._assets_frontend_helpers", "website.assets_wysiwyg", "website.website_builder_assets",
];

/// The keys Odoo reads from a manifest.
const MANIFEST_KEYS: &[&str] = &[
    "name", "summary", "description", "author", "maintainer", "contributors", "website", "license", "sequence", "application",
    "auto_install", "icon", "url", "live_test_url", "version", "depends", "countries", "excludes", "category", "data", "demo",
    "assets", "installable", "external_dependencies", "pre_init_hook", "post_init_hook", "post_load", "uninstall_hook",
    "bootstrap", "init_xml", "update_xml", "demo_xml", "qweb", "images", "web", "cloc_exclude", "new_page_templates",
    "configurator_snippets", "configurator_snippets_addons", "snippet_lists", "theme_customizations", "iap_paid_service",
    "license_url", "images_preview_theme", "other_files",
];

/// What the string at the cursor names.
enum Site {
    Key,
    Module,
    ModulePath,
    AddonsPath,
    Bundle,
}

pub fn completion(session: &mut SessionInfo, file_info: FileInfoKey, line: u32, character: u32) -> Option<CompletionList> {
    let path = session.file_mgr()[file_info].uri.clone();
    if !path.ends_with("__manifest__.py") {
        return None;
    }
    let ast = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned()?;
    let [Stmt::Expr(manifest)] = ast.get_stmts() else { return None };
    let Expr::Dict(dict) = &*manifest.value else { return None };
    let text = session.file_mgr()[file_info].text_document()?.contents().to_string();
    let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
    let mut found = None;
    for item in dict.items.iter() {
        let Some(Expr::StringLiteral(key)) = &item.key else { continue };
        if inside(key, &text, offset).is_some() {
            found = Some((Site::Key, key));
            break;
        }
        let name = key.value.to_str();
        let site = if name == "depends" {
            Some(Site::Module)
        } else if MODULE_PATHS.contains(&name) {
            Some(Site::ModulePath)
        } else {
            None
        };
        if let Some(site) = site {
            if let Some(string) = string_at(&item.value, &text, offset, false) {
                found = Some((site, string.0));
                break;
            }
        } else if name == "assets"
            && let Expr::Dict(bundles) = &item.value {
                for bundle in bundles.items.iter() {
                    if let Some(Expr::StringLiteral(bundle_name)) = &bundle.key
                        && inside(bundle_name, &text, offset).is_some() {
                            found = Some((Site::Bundle, bundle_name));
                            break;
                        }
                    if let Some((string, include)) = string_at(&bundle.value, &text, offset, true) {
                        found = Some((if include { Site::Bundle } else { Site::AddonsPath }, string));
                        break;
                    }
                }
                if found.is_some() {
                    break;
                }
            }
    }
    let (site, string) = found?;
    let start = inside(string, &text, offset)?;
    let typed = text.get(start..offset)?;
    let module_dir = Path::new(&path).parent()?;
    let mut items: Vec<CompletionItem> = vec![];
    match site {
        Site::Key => {
            let typed_key = typed;
            for key in MANIFEST_KEYS.iter().filter(|key| key.starts_with(typed_key)) {
                items.push(item(key, CompletionItemKind::PROPERTY));
            }
        }
        Site::Module => {
            let own = module_dir.file_name()?.to_str()?.to_string();
            let mut names: BTreeSet<String> = session.sync_odoo.modules.keys().map(|name| name.to_string()).collect();
            if let Some(index) = session.sync_odoo.module_index.as_ref() {
                names.extend(index.iter().map(|entry| entry.name.clone()));
            }
            names.remove(&own);
            items.extend(names.iter().filter(|name| name.starts_with(typed)).map(|name| item(name, CompletionItemKind::MODULE)));
        }
        Site::ModulePath => items.extend(entries(module_dir, typed)),
        Site::AddonsPath => {
            let addons = module_dir.parent()?;
            if typed.contains('/') {
                items.extend(entries(addons, typed));
            } else {
                let mut names: BTreeSet<String> = session.sync_odoo.modules.keys().map(|name| name.to_string()).collect();
                if let Some(index) = session.sync_odoo.module_index.as_ref() {
                    names.extend(index.iter().map(|entry| entry.name.clone()));
                }
                items.extend(names.iter().filter(|name| name.starts_with(typed)).map(|name| item(&format!("{name}/"), CompletionItemKind::FOLDER)));
            }
        }
        Site::Bundle => items.extend(BUNDLES.iter().filter(|bundle| bundle.starts_with(typed)).map(|bundle| item(bundle, CompletionItemKind::VALUE))),
    }
    if items.is_empty() {
        return None;
    }
    let range = byte_range_to_lsp_range(&text, start..offset, session.sync_odoo.encoding);
    for item in items.iter_mut() {
        item.text_edit = Some(CompletionTextEdit::Edit(TextEdit { range, new_text: item.label.clone() }));
    }
    Some(CompletionList { is_incomplete: false, items })
}

fn item(label: &str, kind: CompletionItemKind) -> CompletionItem {
    CompletionItem { label: label.to_string(), kind: Some(kind), sort_text: Some(label.to_string()), ..Default::default() }
}

/// The start of the text of a string, if the cursor is inside it (after the opening quote, up to the closing one).
fn inside(string: &ExprStringLiteral, text: &str, offset: usize) -> Option<usize> {
    if string.value.is_implicit_concatenated() {
        return None;
    }
    let range = string.range();
    let raw = text.get(range.start().to_usize()..range.end().to_usize())?;
    let quote = raw.find(['\'', '"'])?;
    let start = range.start().to_usize() + quote + 1;
    (offset >= start && offset < range.end().to_usize()).then_some(start)
}

/// The string at the cursor in a value (a list, a tuple), and whether it is a bundle of an `include`.
fn string_at<'a>(value: &'a Expr, text: &str, offset: usize, bundles: bool) -> Option<(&'a ExprStringLiteral, bool)> {
    match value {
        Expr::StringLiteral(string) => inside(string, text, offset).map(|_| (string, false)),
        Expr::List(list) => list.elts.iter().find_map(|element| string_at(element, text, offset, bundles)),
        Expr::Tuple(tuple) => {
            let include = bundles && matches!(tuple.elts.first(), Some(Expr::StringLiteral(first)) if first.value.to_str() == "include");
            tuple.elts.iter().enumerate().find_map(|(index, element)| match element {
                Expr::StringLiteral(string) if include && index == 1 => inside(string, text, offset).map(|_| (string, true)),
                Expr::StringLiteral(_) if bundles && index == 0 => None,
                _ => string_at(element, text, offset, bundles),
            })
        }
        _ => None,
    }
}

/// The files and folders of `base` that the path typed so far leads to.
fn entries(base: &Path, typed: &str) -> Vec<CompletionItem> {
    let (directory, partial) = typed.rsplit_once('/').unwrap_or(("", typed));
    if typed.starts_with('/') || directory.split('/').any(|segment| segment == "..") {
        return vec![];
    }
    let Ok(read) = std::fs::read_dir(base.join(directory)) else { return vec![] };
    let mut found: Vec<CompletionItem> = read.filter_map(Result::ok).filter_map(|entry| {
        let name = entry.file_name().to_str()?.to_string();
        if name.starts_with('.') || name == "__pycache__" || !name.starts_with(partial) {
            return None;
        }
        let prefix = if directory.is_empty() { String::new() } else { format!("{directory}/") };
        if entry.path().is_dir() {
            Some(item(&format!("{prefix}{name}/"), CompletionItemKind::FOLDER))
        } else {
            Some(item(&format!("{prefix}{name}"), CompletionItemKind::FILE))
        }
    }).collect();
    found.sort_by(|a, b| a.label.cmp(&b.label));
    found
}
