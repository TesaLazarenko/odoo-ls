//! Go to definition on a key of a `__manifest__.py` (`'name'`, `'depends'`, `'data'`...). Odoo declares the keys in
//! two places: the field of `ir.module.module` that `update_list` copies the value into (`get_values_from_terp`,
//! `_update_from_terp`: `'name'` is `shortdesc`, `'depends'` is `dependencies_id`), and the defaults of
//! `_DEFAULT_MANIFEST` in `odoo/modules/module.py`, which lists the other keys too (`'data'`, `'assets'`, the hooks;
//! `name` and `license`, mandatory, only in a comment). Both are given, the field first.

use ruff_python_ast::{Expr, ExprStringLiteral, Stmt};
use ruff_python_trivia::CommentRanges;
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::file_mgr::{FileInfo, FileMgr};
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::features::folding_range::is_own_line;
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
        commented_key(&text, CommentRanges::from(py_ast.parsed.tokens()).comments_in_range(dict.range()), name)
    })?;
    Some(GotoSourceType::Location { uri: module_path, range })
}

/// The range of `name` in a comment line `#name, ...`, `# name: ...` or `# - name`, among the comment tokens
/// `comments` of `text`. A comment after code on its line (`'bootstrap': False,  # web`) does not name a key.
fn commented_key(text: &str, comments: &[TextRange], name: &str) -> Option<TextRange> {
    for range in comments {
        if !is_own_line(text, range.start()) {
            continue;
        }
        let Some(comment) = text.get(range.start().to_usize()..range.end().to_usize()).and_then(|c| c.strip_prefix('#')) else { continue };
        // `# - name` from Odoo 19: an item of the list of mandatory keys
        let rest = comment.trim_start();
        let rest = rest.strip_prefix('-').map(str::trim_start).unwrap_or(rest);
        let gap = comment.len() - rest.len();
        let Some(after) = rest.strip_prefix(name) else { continue };
        // the token of a comment ends before the end of the line
        if matches!(after.chars().next(), None | Some(',' | ':' | ' ')) {
            let at = range.start().to_usize() + 1 + gap;
            return Some(TextRange::new(TextSize::new(at as u32), TextSize::new((at + name.len()) as u32)));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use ruff_python_ast::PySourceType;
    use ruff_python_parser::parse_unchecked_source;

    /// As `default_entry` does: the comments within the dictionary assigned in `text`.
    fn key(text: &str, name: &str) -> Option<TextRange> {
        let parsed = parse_unchecked_source(text, PySourceType::Python);
        let dict = TextRange::new(TextSize::new(text.find('{').unwrap() as u32), TextSize::new(text.rfind('}').unwrap() as u32 + 1));
        commented_key(text, CommentRanges::from(parsed.tokens()).comments_in_range(dict), name)
    }

    #[test]
    fn commented_key_finds_the_mandatory_keys() {
        let text = "X = {\n    'data': [],\n    #name, mandatory\n    # license: mandatory\n    #names_other, no\n}\n";
        let found = key(text, "name").unwrap();
        assert_eq!(&text[found.start().to_usize()..found.end().to_usize()], "name");
        assert_eq!(found.start().to_usize(), text.find("#name").unwrap() + 1);
        let found = key(text, "license").unwrap();
        assert_eq!(found.start().to_usize(), text.find("license").unwrap());
        assert!(key(text, "names").is_none());
        assert!(key(text, "version").is_none());
        // Odoo 19 and later; `\r\n` ends a line as `\n` does
        for eol in ["\n", "\r\n"] {
            let text = "X = {\n    # Mandatory fields (with no defaults):\n    # - author\n    # - license\n    # - name\n    'data': [],\n}\n".replace('\n', eol);
            for name in ["author", "license", "name"] {
                let found = key(&text, name).unwrap();
                assert_eq!(&text[found.start().to_usize()..found.end().to_usize()], name);
                assert_eq!(found.start().to_usize(), text.find(&format!("- {name}")).unwrap() + 2);
            }
            assert!(key(&text, "Mandatory").is_some());
            assert!(key(&text, "fields").is_none());
        }
    }

    #[test]
    fn commented_key_ignores_strings_and_trailing_comments() {
        let text = "_DEFAULT_MANIFEST = {\n    'description': \"\"\"\n#name, see below\n\"\"\",\n    'bootstrap': False,  # web\n    #name, mandatory\n}\n# license\n";
        let found = key(text, "name").unwrap();
        assert_eq!(found.start().to_usize(), text.find("#name, mandatory").unwrap() + 1);
        // after code on its line
        assert!(key(text, "web").is_none());
        // outside the dictionary
        assert!(key(text, "license").is_none());
    }
}
