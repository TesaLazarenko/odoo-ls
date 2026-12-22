//! `textDocument/documentLink`: the files a text names, which open in the editor.
//!
//! - `__manifest__.py`: the files of `data`, `demo`, `assets`, `images`... and its `icon`.
//! - Python: the strings that are the path of a file of a module (`'base/data/res.lang.csv'` of
//!   `file_open`, `'/web/static/img/logo.png'`).
//! - XML: the attributes that are such a path (`file="module/data/x.xml"`,
//!   `src="/module/static/img/x.png"`).

use std::path::{Path, PathBuf};

use lsp_types::{DocumentLink, DocumentLinkParams};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::core::file_mgr::{FileInfoKey, FileMgr};
use crate::features::lsp_requests::opened_file;
use crate::oyarn;
use crate::threads::SessionInfo;
use crate::utils::PathSanitizer;

pub struct DocumentLinkFeature;

/// The keys of a manifest whose values are paths relative to the module.
pub(crate) const MODULE_PATHS: &[&str] = &["data", "demo", "qweb", "init_xml", "update_xml", "demo_xml", "other_files", "images"];

impl DocumentLinkFeature {
    pub fn get(session: &mut SessionInfo, params: DocumentLinkParams) -> Option<Vec<DocumentLink>> {
        let file = opened_file(session, &params.text_document.uri)?;
        if file.path.ends_with("__manifest__.py") {
            Self::manifest(session, &file.path, file.info)
        } else if file.path.ends_with(".py") {
            Self::python(session, file.info)
        } else if file.path.ends_with(".xml") {
            Self::xml(session, file.info)
        } else {
            None
        }
    }

    fn manifest(session: &mut SessionInfo, path: &str, info: FileInfoKey) -> Option<Vec<DocumentLink>> {
        let module_dir = Path::new(path).parent()?.to_path_buf();
        let addons_dir = module_dir.parent()?.to_path_buf();
        let ast = session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned()?;
        let Some(Stmt::Expr(manifest)) = ast.get_stmts().first() else { return None };
        let Expr::Dict(dict) = &*manifest.value else { return None };
        // (path, range, the folder it is relative to; none: `module/...`, of any addons path)
        let mut paths: Vec<(String, TextRange, Option<&Path>)> = vec![];
        for item in dict.items.iter() {
            let Some(Expr::StringLiteral(key)) = &item.key else { continue };
            let key = key.value.to_str();
            if MODULE_PATHS.contains(&key) {
                Self::strings(&item.value, &mut |path, range| paths.push((path, range, Some(&module_dir))));
            } else if key == "assets" {
                // `'web.assets_backend': ['module/static/src/x.js', ('include', ...)]`: from the addons folder
                if let Expr::Dict(bundles) = &item.value {
                    for bundle in bundles.items.iter() {
                        Self::strings(&bundle.value, &mut |path, range| paths.push((path, range, Some(&addons_dir))));
                    }
                }
            } else if key == "icon" {
                // `'/module/static/description/icon.png'`
                Self::strings(&item.value, &mut |path, range| paths.push((path, range, None)));
            }
        }
        let links = paths.into_iter().filter_map(|(path, range, base)| {
            if path.contains('*') || path.contains('?') {
                return None;
            }
            let target = base.map(|base| base.join(&path)).filter(|target| target.is_file())
                .or_else(|| Self::module_file(session, &path))?;
            // inside the quotes
            let inner = TextRange::new(range.start() + TextSize::new(1), range.end() - TextSize::new(1));
            Some(Self::link(session, info, inner, &target))
        }).collect();
        Some(links)
    }

    fn link(session: &SessionInfo, info: FileInfoKey, range: TextRange, target: &Path) -> DocumentLink {
        DocumentLink {
            range: session.file_mgr()[info].text_range_to_range(range, session.sync_odoo.encoding),
            target: Some(FileMgr::pathname2uri(&target.sanitize())),
            tooltip: None,
            data: None,
        }
    }

    /// The file `module/rest` or `/module/rest` names, if `module` is a module of the addons paths
    /// and the file exists.
    fn module_file(session: &SessionInfo, value: &str) -> Option<PathBuf> {
        let (module, rest) = value.strip_prefix('/').unwrap_or(value).split_once('/')?;
        if module.is_empty() || rest.is_empty() || rest.ends_with('/') || value.contains(|c: char| c.is_whitespace() || "*?<>{}|\\".contains(c)) {
            return None;
        }
        if rest.split('/').any(|segment| segment.is_empty() || segment == "..") {
            return None;
        }
        let module = session.sync_odoo.modules.get(&oyarn!("{}", module))?.upgrade(session.st())?;
        let target = Path::new(&session.st()[module].path).join(rest);
        target.is_file().then_some(target)
    }

    /// The strings of a Python file that are the path of a file of a module.
    fn python(session: &mut SessionInfo, info: FileInfoKey) -> Option<Vec<DocumentLink>> {
        let ast = session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned()?;
        let text = session.file_mgr()[info].text_document()?.contents().to_string();
        let mut strings = Strings::default();
        strings.visit_body(ast.get_stmts());
        let links = strings.found.into_iter().filter_map(|(value, range)| {
            let target = Self::module_file(session, &value)?;
            // the value inside its quotes and prefix
            let start = range.start().to_usize() + text.get(range.start().to_usize()..range.end().to_usize())?.find(value.as_str())?;
            let inner = TextRange::new(TextSize::new(start as u32), TextSize::new((start + value.len()) as u32));
            Some(Self::link(session, info, inner, &target))
        }).collect();
        Some(links)
    }

    /// The attributes of an XML file that are the path of a file of a module.
    fn xml(session: &mut SessionInfo, info: FileInfoKey) -> Option<Vec<DocumentLink>> {
        let text = session.file_mgr()[info].text_document()?.contents().to_string();
        let mut buffer = String::new();
        let tree = crate::features::xml_repair::parse(&text, &mut buffer)?;
        let document = tree.document;
        let mut links = vec![];
        for node in document.descendants().filter(|node| node.is_element()) {
            for attribute in node.attributes() {
                let value = attribute.value();
                let range = attribute.range_value();
                // an entity in the value: its text is not the one of the file
                if !value.contains('/') || range.len() != value.len() {
                    continue;
                }
                if let Some(target) = Self::module_file(session, value) {
                    let range = TextRange::new(TextSize::new(range.start as u32), TextSize::new(range.end as u32));
                    links.push(Self::link(session, info, range, &target));
                }
            }
        }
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

/// The plain string literals of a file with a `/` (not the f-strings, nor the concatenated ones).
#[derive(Default)]
struct Strings {
    found: Vec<(String, TextRange)>,
}

impl<'a> Visitor<'a> for Strings {
    fn visit_expr(&mut self, expr: &'a Expr) {
        match expr {
            Expr::StringLiteral(string) => {
                let value = string.value.to_str();
                if value.contains('/') && !string.value.is_implicit_concatenated() {
                    self.found.push((value.to_string(), string.range()));
                }
            },
            _ => visitor::walk_expr(self, expr),
        }
    }
}
