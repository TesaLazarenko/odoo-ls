use std::path::{Path, PathBuf};

use tracing::trace;

use crate::{Sy, constants::{BuildStatus, DiagnosticSource, MissingDataSource}, core::{diagnostics::{Diag, DiagnosticCode, create_diag}, file_mgr::{Ast, FileInfo, FileMgr, JsImport, JsModuleInterface}, js_import_graph::normalize, tsserver_paths}, features::xml_ast_utils::XmlAstUtils};
use crate::utils::{HashMap, HashSet, PathSanitizer};
use crate::{
    constants::{BuildSteps, DEBUG_STEPS},
    core::{
        symbols::{ModuleSymbol, symbol_keys::JsFileKey},
    },
    threads::SessionInfo,
};

pub struct JsValidator {
    pub js_symbol: JsFileKey,
}

impl JsValidator {

    pub fn new(symbol: JsFileKey) -> Self {
        Self {
            js_symbol: symbol,
        }
    }

    pub fn validate(&mut self, session: &mut SessionInfo) {
        if DEBUG_STEPS {
            let name = &session.st()[self.js_symbol].name;
            trace!("Validating JS File {}", name);
        }
        if !session.st().ready_for_step(self.js_symbol.into(), BuildSteps::VALIDATION) {
            return;
        }
        session.st_mut().set_build_status(self.js_symbol.into(), BuildSteps::VALIDATION, BuildStatus::IN_PROGRESS);
        let mut diagnostics = vec![];
        let (file_info, loaded) = FileMgr::get_or_recreate_file_info(session, self.js_symbol.into());
        if !loaded {
            session.st_mut().set_build_status(self.js_symbol.into(), BuildSteps::VALIDATION, BuildStatus::INVALID);
            return;
        }
        if !session.file_mgr()[file_info].file_info_ast.ast.is_built() {
            // JS Symbols do not go through the arch step,
            // Custom JS files may not have been built yet, so we need to build the AST first before validating
            FileInfo::prepare_ast(session, file_info);
        }
        let Ast::JsAst(js_ast) = &session.file_mgr()[file_info].file_info_ast.ast else {
            // Still not built or not a JS AST, something went wrong, we cannot validate this file
            session.st_mut().set_build_status(self.js_symbol.into(), BuildSteps::VALIDATION, BuildStatus::INVALID);
            return;
        };
        let template_refs: Vec<_> = session.sync_odoo.component_mgr.template_refs_by_file(&session.file_mgr()[file_info].uri).cloned().collect();
        let js_imports = js_ast.js_imports.clone();
        let inline_templates = js_ast.inline_templates.clone();
        let interface = js_ast.interface.clone();
        crate::core::odoo::SyncOdoo::update_js_exports(session, &session.file_mgr()[file_info].uri.clone(), exports_hash(&interface));
        let importer = session.file_mgr()[file_info].uri.clone();
        self.validate_import_scope(session, &js_imports, &mut diagnostics);
        self.validate_import_targets(session, &importer, &js_imports, &interface, &mut diagnostics);

        if session.sync_odoo.entry_point_mgr[session.sync_odoo.symbol_table.get_entry(self.js_symbol)].is_main() {
            for template_ref in template_refs.iter() {
                // `static template = ""`: an abstract component, never rendered itself (its subclasses
                // set the template, as FormGroup in Odoo); a template the file registers at run time
                if template_ref.t_name.is_empty() || inline_templates.contains(&template_ref.t_name) {
                    continue;
                }
                if !XmlAstUtils::ensure_js_template_validity(session, &template_ref.t_name) {
                    session.st_mut()[self.js_symbol].not_found_data_ids.insert(MissingDataSource::TEMPLATE(Sy!(template_ref.t_name.clone())), BuildSteps::VALIDATION);
                        let main_entry = session.sync_odoo.get_main_entry();
                        session.ep_mgr_mut()[main_entry].not_found_data_ids.insert(self.js_symbol.into());
                    // declared by a module that is not loaded: loaded, then validated again
                    if !crate::core::odoo::SyncOdoo::defer_template_name(session, &template_ref.t_name, self.js_symbol.into(), BuildSteps::VALIDATION) {
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS06000, &[], template_ref.range));
                    }
                } else if let Some(imps) = session.sync_odoo.js_templates.get_mut(&template_ref.t_name) {
                    for template_imp in imps.iter_valid(&session.sync_odoo.symbol_table) {
                        let xml_file = session.st().get_file(template_imp.into()).expect("Template should be in a file");
                        session.st_mut().add_dependency(self.js_symbol.into(), xml_file, BuildSteps::VALIDATION, BuildSteps::ARCH_EVAL);
                    }
                }
            }
        }
        // the services that no module registers; never for a text that does not parse
        if !interface.syntax_error && session.sync_odoo.entry_point_mgr[session.sync_odoo.symbol_table.get_entry(self.js_symbol)].is_main() {
            diagnostics.extend(crate::features::registry_keys::validate_js(session, &importer, self.js_symbol.into()));
        }
        session.file_mgr_mut()[file_info].replace_diagnostics(DiagnosticSource::JS_VALIDATION, diagnostics);
        FileInfo::publish_diagnostics(session, file_info);
        session.st_mut().set_build_status(self.js_symbol.into(), BuildSteps::VALIDATION, BuildStatus::DONE);
    }

    /// Whether each import names a module that exists (OLS06002) and a name that module exports
    /// (OLS06003). Only what can be known is reported: an import of an npm package, of an
    /// `@odoo/...` name, of a module that is not loaded is not checked; a name is checked only
    /// against an ES module of the session that lists all its exports (no `export *`, no
    /// `odoo.define`, not `@odoo-module ignore`). The test code (`static/tests`) is not checked: the
    /// test framework replaces modules by mocks that export more names, or define modules of no file
    /// (`MODULE_MOCKS_BY_NAME` of `module_set.hoot.js`: `@web/core/utils/indexed_db` gives
    /// `_OriginalIndexedDB` in Odoo 19). A file with such a diagnostic is validated again when any JS
    /// file changes (the missing file or name may come with it).
    fn validate_import_targets(&self, session: &mut SessionInfo, importer: &str, imports: &[JsImport], interface: &JsModuleInterface, diagnostics: &mut Vec<Diag>) {
        if interface.ignored || importer.contains("/static/tests/") {
            return;
        }
        let mut targets: HashMap<&str, ImportTarget> = HashMap::default();
        let count = diagnostics.len();
        for import in imports {
            let target = targets.entry(import.specifier.as_str()).or_insert_with(|| resolve_import_target(session, &import.specifier, importer));
            if matches!(target, ImportTarget::Missing) {
                if is_defined_name(session, &import.specifier) || defined_in_module_files(session, &import.specifier) {
                    *target = ImportTarget::Unknown;
                    continue;
                }
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS06002, &[&import.specifier], import.range));
            }
        }
        for named in &interface.named_imports {
            let Some(ImportTarget::File(path)) = targets.get(named.specifier.as_str()) else {
                continue;
            };
            let Some(target_info) = session.file_mgr().get_file_info(path) else { continue };
            if !session.file_mgr()[target_info].file_info_ast.ast.is_built() {
                FileInfo::prepare_ast(session, target_info);
            }
            let Ast::JsAst(target) = &session.file_mgr()[target_info].file_info_ast.ast else { continue };
            let target = target.interface.clone();
            session.sync_odoo.add_js_import_target(path, exports_hash(&target), self.js_symbol.into());
            if target.ignored || target.syntax_error || target.has_star_export || !target.defined_names.is_empty() || target.export_names.is_empty()
                || target.export_names.contains(&named.name) {
                continue;
            }
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS06003, &[&named.name, &named.specifier], named.range));
        }
        if diagnostics.len() > count {
            session.sync_odoo.add_js_import_dependent(self.js_symbol.into());
        }
    }

    /// Whether `mod` in "import from @mod/some/path" is part of the current module's dependencies
    fn validate_import_scope(&self, session: &mut SessionInfo, imports: &[JsImport], diagnostics: &mut Vec<Diag>) {
        let Some(module) = session.st().find_module(self.js_symbol) else {
            return;
        };
        for import in imports.iter() {
            // `@mail/core/store` -> `mail`.
            let Some((name, _sub_path)) = import.specifier.strip_prefix('@').and_then(|rest| rest.split_once('/')) else {
                continue;
            };
            let target = session.sync_odoo.modules.get(name).and_then(|module| module.upgrade(session.st()));
            let Some(target) = target else {
                // a module of the addons paths that is not loaded: loaded, then validated again
                crate::core::odoo::SyncOdoo::defer_to_unloaded(session, crate::core::odoo::Unloaded::Module(name), self.js_symbol.into(), BuildSteps::VALIDATION);
                continue;
            };
            let target_name = session.st()[target].dir_name.clone();
            if ModuleSymbol::is_in_deps(session.st(), module, &target_name) {
                continue;
            }
            diagnostics.extend(create_diag(
                session,
                DiagnosticCode::OLS06001,
                &[&target_name, &session.st()[module].dir_name],
                import.range
            ));
        }
    }
}

/// Where an import specifier leads, see [`resolve_import_target`].
enum ImportTarget {
    /// A file on disk.
    File(String),
    /// A path of a loaded module (`@module/...`), or relative, with no file.
    Missing,
    /// Not checked: an npm package, an `@odoo/...` name, a module that is not loaded, a name
    /// defined by a file of another path.
    Unknown,
}

/// The file an import specifier names, as Odoo's transpiler names a file (`url_to_module_path`):
/// `@module/x` is `<module>/static/src/x.js` (or `x/index.js`; `@module/../tests/x` climbs to
/// `static/tests`), a relative specifier is relative to the importing file. Looked up on disk:
/// a file of a bundle the server does not know still counts.
fn resolve_import_target(session: &SessionInfo, specifier: &str, importer: &str) -> ImportTarget {
    let base = if let Some(rest) = specifier.strip_prefix('@') {
        let Some((name, sub_path)) = rest.split_once('/') else { return ImportTarget::Unknown };
        let Some(module) = session.sync_odoo.modules.get(name).and_then(|module| module.upgrade(session.st())) else {
            return ImportTarget::Unknown;
        };
        PathBuf::from(&session.st()[module].path).join("static").join("src").join(sub_path)
    } else if specifier.starts_with("./") || specifier.starts_with("../") {
        let Some(dir) = Path::new(importer).parent() else { return ImportTarget::Unknown };
        dir.join(specifier)
    } else {
        return ImportTarget::Unknown;
    };
    let base = normalize(base).sanitize();
    [base.clone(), format!("{base}.js"), format!("{base}.ts"), format!("{base}/index.js")]
        .into_iter()
        .find(|candidate| Path::new(candidate).is_file())
        .map_or(ImportTarget::Missing, ImportTarget::File)
}

/// What tells whether an import of a name from a file is right, hashed.
fn exports_hash(interface: &JsModuleInterface) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut names: Vec<&String> = interface.export_names.iter().collect();
    names.sort();
    let mut hasher = DefaultHasher::new();
    (names, interface.ignored, interface.syntax_error, interface.has_star_export, interface.defined_names.is_empty()).hash(&mut hasher);
    hasher.finish()
}

/// What is defined by files read from disk, kept until a JS file appears, changes on disk or goes away.
#[derive(Debug, Clone, Default)]
pub struct DefinedOnDisk {
    /// For a number of loaded modules: the aliases of their `static/lib` files and the names of the JS files not
    /// parsed yet.
    names: Option<(usize, HashSet<String>)>,
    /// For a specifier, see [`defined_in_module_files`].
    in_module_files: HashMap<String, bool>,
}

/// Whether a JS file of the session defines the module name `specifier` besides its path (`alias=`, `odoo.define`),
/// or it is an alias of a `static/lib` file of a loaded module.
fn is_defined_name(session: &mut SessionInfo, specifier: &str) -> bool {
    let file_mgr = session.file_mgr();
    let parsed = file_mgr.iter_file_keys().any(|key| matches!(&file_mgr[*key].file_info_ast.ast,
        Ast::JsAst(js_ast) if js_ast.interface.defined_names.iter().any(|name| name == specifier)));
    if parsed {
        return true;
    }
    let modules = session.sync_odoo.modules.len();
    if session.sync_odoo.js_defined.names.as_ref().is_none_or(|(count, _)| *count != modules) {
        let names = names_on_disk(session);
        session.sync_odoo.js_defined.names = Some((modules, names));
    }
    session.sync_odoo.js_defined.names.as_ref().is_some_and(|(_, names)| names.contains(specifier))
}

fn names_on_disk(session: &SessionInfo) -> HashSet<String> {
    let file_mgr = session.file_mgr();
    let mut names: HashSet<String> = HashSet::default();
    for key in file_mgr.iter_file_keys() {
        let file = &file_mgr[*key];
        if matches!(file.file_info_ast.ast, Ast::Pending) && file.uri.ends_with(".js") {
            let mut interface = JsModuleInterface::default();
            interface.read_header(&std::fs::read_to_string(&file.uri).unwrap_or_default());
            names.extend(interface.defined_names);
        }
    }
    for module in session.sync_odoo.modules.values().filter_map(|module| module.upgrade(session.st())) {
        names.extend(tsserver_paths::lib_aliases(Path::new(&session.st()[module].path)));
    }
    names
}

/// Whether a JS file of the module `specifier` names (`@module/...`) defines it with
/// `odoo.define`, read from disk: a file outside the bundles the server knows.
fn defined_in_module_files(session: &mut SessionInfo, specifier: &str) -> bool {
    if let Some(&defined) = session.sync_odoo.js_defined.in_module_files.get(specifier) {
        return defined;
    }
    let defined = is_in_module_files(session, specifier);
    session.sync_odoo.js_defined.in_module_files.insert(specifier.to_string(), defined);
    defined
}

fn is_in_module_files(session: &SessionInfo, specifier: &str) -> bool {
    let Some((name, _)) = specifier.strip_prefix('@').and_then(|rest| rest.split_once('/')) else { return false };
    let Some(module) = session.sync_odoo.modules.get(name).and_then(|module| module.upgrade(session.st())) else { return false };
    let quoted = [format!("\"{specifier}\""), format!("'{specifier}'")];
    tsserver_paths::collect_js_files(&Path::new(&session.st()[module].path).join("static")).iter().any(|file| {
        std::fs::read_to_string(file).is_ok_and(|text| text.contains("odoo.define(") && quoted.iter().any(|q| text.contains(q.as_str())))
    })
}
