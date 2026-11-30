//! `textDocument/documentLink`: the files a `__manifest__.py` names (`data`, `demo`, `assets`...),
//! which open in the editor.

use std::path::Path;

use lsp_types::{DocumentLink, DocumentLinkParams};
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::file_mgr::FileMgr;
use crate::features::lsp_requests::opened_file;
use crate::threads::SessionInfo;
use crate::utils::PathSanitizer;

pub struct DocumentLinkFeature;

/// The keys of a manifest whose values are paths relative to the module.
const MODULE_PATHS: &[&str] = &["data", "demo", "qweb", "init_xml", "update_xml", "demo_xml", "other_files"];

impl DocumentLinkFeature {
    pub fn get(session: &mut SessionInfo, params: DocumentLinkParams) -> Option<Vec<DocumentLink>> {
        let file = opened_file(session, &params.text_document.uri)?;
        if !file.path.ends_with("__manifest__.py") {
            return None;
        }
        let module_dir = Path::new(&file.path).parent()?.to_path_buf();
        let addons_dir = module_dir.parent()?.to_path_buf();
        let ast = session.file_mgr()[file.info].file_info_ast.ast.as_py_ast().cloned()?;
        let Some(Stmt::Expr(manifest)) = ast.get_stmts().first() else { return None };
        let Expr::Dict(dict) = &*manifest.value else { return None };
        let mut paths: Vec<(String, TextRange, &Path)> = vec![];
        for item in dict.items.iter() {
            let Some(Expr::StringLiteral(key)) = &item.key else { continue };
            let key = key.value.to_str();
            if MODULE_PATHS.contains(&key) {
                Self::strings(&item.value, &mut |path, range| paths.push((path, range, &module_dir)));
            } else if key == "assets" {
                // `'web.assets_backend': ['module/static/src/x.js', ('include', ...)]`: from the addons folder
                if let Expr::Dict(bundles) = &item.value {
                    for bundle in bundles.items.iter() {
                        Self::strings(&bundle.value, &mut |path, range| paths.push((path, range, &addons_dir)));
                    }
                }
            }
        }
        let links = paths.into_iter().filter_map(|(path, range, base)| {
            if path.contains('*') || path.contains('?') {
                return None;
            }
            let target = base.join(&path);
            if !target.is_file() {
                return None;
            }
            // inside the quotes
            let inner = TextRange::new(range.start() + TextSize::new(1), range.end() - TextSize::new(1));
            Some(DocumentLink {
                range: session.file_mgr()[file.info].text_range_to_range(inner, session.sync_odoo.encoding),
                target: Some(FileMgr::pathname2uri(&target.sanitize())),
                tooltip: None,
                data: None,
            })
        }).collect();
        Some(links)
    }

    /// The string literals of a list or tuple (also nested: `('include', 'web._assets_helpers')`).
    fn strings(value: &Expr, found: &mut dyn FnMut(String, TextRange)) {
        match value {
            Expr::List(list) => list.elts.iter().for_each(|e| Self::strings(e, found)),
            Expr::Tuple(tuple) => tuple.elts.iter().for_each(|e| Self::strings(e, found)),
            Expr::StringLiteral(s) => found(s.value.to_str().to_string(), s.range()),
            _ => {},
        }
    }
}
