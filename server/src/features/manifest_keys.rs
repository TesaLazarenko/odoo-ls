//! Go to definition on a key of a `__manifest__.py` (`'name'`, `'depends'`, `'data'`...). Odoo declares the keys in
//! two places: the field of `ir.module.module` that `update_list` copies the value into (`get_values_from_terp`,
//! `_update_from_terp`: `'name'` is `shortdesc`, `'depends'` is `dependencies_id`), and the defaults of
//! `_DEFAULT_MANIFEST` in `odoo/modules/module.py`, which lists the other keys too (`'data'`, `'assets'`, the hooks;
//! `name` and `license`, mandatory, only in a comment). Both are given, the field first.

use ruff_python_ast::{Expr, ExprStringLiteral, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::file_mgr::{FileInfo, FileMgr};
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::features::goto_utils::{GotoSource, GotoSourceType};
use crate::threads::SessionInfo;

/// The keys of a manifest Odoo copies into a field of `ir.module.module`, and that field. A field the loaded version
/// of Odoo does not have (`country_ids` before 18, `iap_paid_service` before 20) is skipped.
const MODULE_FIELDS: [(&str, &str); 20] = [
    ("name", "shortdesc"),
    ("summary", "summary"),
    ("description", "description"),
    ("author", "author"),
    ("maintainer", "maintainer"),
    ("contributors", "contributors"),
    ("website", "website"),
    ("license", "license"),
    ("sequence", "sequence"),
    ("application", "application"),
    ("auto_install", "auto_install"),
    ("icon", "icon"),
    ("url", "url"),
    ("live_test_url", "url"),
    ("iap_paid_service", "iap_paid_service"),
    ("version", "latest_version"),
    ("depends", "dependencies_id"),
    ("countries", "country_ids"),
    ("excludes", "exclusion_ids"),
    ("category", "category_id"),
];

/// The key of the manifest dictionary at `offset`, when the file is a `__manifest__.py`.
pub fn key_at(path: &str, stmts: &[Stmt], offset: u32) -> Option<ExprStringLiteral> {
    if !path.ends_with("__manifest__.py") {
        return None;
    }
    let [Stmt::Expr(manifest)] = stmts else { return None };
    let Expr::Dict(dict) = &*manifest.value else { return None };
    dict.items.iter().find_map(|item| match item.key.as_ref() {
        Some(Expr::StringLiteral(key)) if key.range().contains_inclusive(TextSize::new(offset)) => Some(key.clone()),
        _ => None,
    })
}

/// Where Odoo declares the manifest key `key` of the manifest at `path`: the field of `ir.module.module`, the entry of
/// `_DEFAULT_MANIFEST`. Nothing for a key Odoo does not know.
pub fn sources(session: &mut SessionInfo, path: &str, key: &ExprStringLiteral) -> Vec<GotoSource> {
    let name = key.value.to_str();
    let origin = Some(FileMgr::text_range_to_range(session, path, key.range()));
    let mut sources = vec![];
    if let Some(field) = module_field(session, name) {
        sources.push(GotoSource { source: GotoSourceType::SymbolKey(field), origin_selection_range: origin });
    }
    if let Some(source) = default_entry(session, name) {
        sources.push(GotoSource { source, origin_selection_range: origin });
    }
    sources
}

/// The field of `ir.module.module` that holds the value of the manifest key `name`.
fn module_field(session: &mut SessionInfo, name: &str) -> Option<SymbolKey> {
    let &(_, field) = MODULE_FIELDS.iter().find(|(key, _)| *key == name)?;
    let model = session.sync_odoo.model_mgr.get_model("ir.module.module")?;
    let classes: Vec<SymbolKey> = model.get_main_symbols(session, None).map(SymbolKey::from).collect();
    classes.into_iter().find_map(|class| session.st().get_symbol(class, (&[] as &[&str], &[field]), u32::MAX).first().copied())
        .filter(|&symbol| session.st().get_file(symbol).is_some())
}

/// The entry of `_DEFAULT_MANIFEST` for the key `name`: `'data': []`, or the comment that names a mandatory key
/// (`#name, mandatory`). `None` when the key is not there.
fn default_entry(session: &mut SessionInfo, name: &str) -> Option<GotoSourceType> {
    let odoo_path = session.sync_odoo.config.odoo_path().clone()?;
    let variable = session.sync_odoo.get_symbol(&odoo_path, (&["odoo", "modules", "module"], &["_DEFAULT_MANIFEST"]), u32::MAX)
        .into_iter()
        .find(|symbol| matches!(symbol, SymbolKey::Variable(_)))?;
    let file = session.st().get_file(variable)?;
    let module_path = session.st().file_path(file).to_string();
    let file_info = session.file_mgr().get_file_info(&module_path)?;
    // may have been evicted from the AST cache
    if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
        FileInfo::prepare_ast(session, file_info);
    }
    let py_ast = session.file_mgr()[file_info].file_info_ast.ast.as_py_ast().cloned()?;
    let dict = py_ast.get_stmts().iter().find_map(|stmt| {
        let (targets, value): (Vec<&Expr>, &Expr) = match stmt {
            Stmt::Assign(assign) => (assign.targets.iter().collect(), &assign.value),
            Stmt::AnnAssign(assign) => (vec![&*assign.target], assign.value.as_deref()?),
            _ => return None,
        };
        let named = targets.iter().any(|target| matches!(target, Expr::Name(n) if n.id.as_str() == "_DEFAULT_MANIFEST"));
        match value {
            Expr::Dict(dict) if named => Some(dict.clone()),
            _ => None,
        }
    })?;
    let range = dict.items.iter().find_map(|item| match item.key.as_ref() {
        Some(Expr::StringLiteral(key)) if key.value.to_str() == name => Some(key.range()),
        _ => None,
    }).or_else(|| {
        // `#name, mandatory`, `#license, mandatory`: in a comment between the entries
        let text = session.file_mgr()[file_info].text_document()?.contents().to_string();
        commented_key(&text, dict.range(), name)
    })?;
    Some(GotoSourceType::Location { uri: module_path, range })
}

/// The range of `name` in a comment line `#name, ...`, `# name: ...` or `# - name` within `range` of `text`.
fn commented_key(text: &str, range: TextRange, name: &str) -> Option<TextRange> {
    let start = range.start().to_usize();
    let body = text.get(start..range.end().to_usize())?;
    let mut offset = start;
    for line in body.split_inclusive('\n') {
        let indent = line.len() - line.trim_start().len();
        if let Some(comment) = line.trim_start().strip_prefix('#') {
            // `# - name` from Odoo 19: an item of the list of mandatory keys
            let rest = comment.trim_start();
            let rest = rest.strip_prefix('-').map(str::trim_start).unwrap_or(rest);
            let gap = comment.len() - rest.len();
            let follows = rest.strip_prefix(name).and_then(|after| after.chars().next());
            if matches!(follows, Some(',' | ':' | ' ' | '\n' | '\r')) {
                let at = offset + indent + 1 + gap;
                return Some(TextRange::new(TextSize::new(at as u32), TextSize::new((at + name.len()) as u32)));
            }
        }
        offset += line.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commented_key_finds_the_mandatory_keys() {
        let text = "X = {\n    'data': [],\n    #name, mandatory\n    # license: mandatory\n    #names_other, no\n}\n";
        let range = TextRange::new(TextSize::new(4), TextSize::new(text.len() as u32));
        let found = commented_key(text, range, "name").unwrap();
        assert_eq!(&text[found.start().to_usize()..found.end().to_usize()], "name");
        assert_eq!(found.start().to_usize(), text.find("#name").unwrap() + 1);
        let found = commented_key(text, range, "license").unwrap();
        assert_eq!(found.start().to_usize(), text.find("license").unwrap());
        assert!(commented_key(text, range, "names").is_none());
        assert!(commented_key(text, range, "version").is_none());
        // Odoo 19 and later
        let text = "X = {\n    # Mandatory fields (with no defaults):\n    # - author\n    # - license\n    # - name\n    'data': [],\n}\n";
        let range = TextRange::new(TextSize::new(4), TextSize::new(text.len() as u32));
        for name in ["author", "license", "name"] {
            let found = commented_key(text, range, name).unwrap();
            assert_eq!(&text[found.start().to_usize()..found.end().to_usize()], name);
        }    }
}
