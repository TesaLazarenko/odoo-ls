use crate::core::symbols::storage::symbol_mgr::SectionSymbols;
use crate::core::file_mgr::NoqaInfo;
use crate::core::symbols::SymbolTable;
use crate::core::static_condition::TypingAliases;
use crate::core::symbols::storage::dependency_mgr::{DependenciesTable, DependentsTable};
use crate::core::symbols::symbol_keys::{JsFileKey, ModuleKey, NamespaceKey, SourceFileKey, SymbolKey, XmlId};
use crate::core::symbols::symbol_mgr::SectionRange;
use super::symbol_mgr::SymbolMgr;
use crate::utils::{PathSanitizer};
use crate::weak_collections::WeakSet;
use crate::{constants::*, oyarn};
use ruff_text_size::TextRange;
use crate::utils::{HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ModuleSymbol {
    pub name: OYarn,
    pub path: String,
    pub init_path: String,
    pub is_external: bool,
    pub(in crate::core::symbols) root_path: String,
    pub(in crate::core::symbols) loaded: bool,
    pub module_name: OYarn,
    pub dir_name: OYarn,
    pub depends: Vec<(OYarn, TextRange)>,
    pub(in crate::core::symbols) all_depends: HashSet<OYarn>, //computed all depends to avoid too many recomputations
    pub(in crate::core::symbols) data: Vec<(String, TextRange)>,
    pub xml_ids: HashMap<OYarn, WeakSet<XmlId>>, //Reference to xmlNode declaring xml_id. Can be from python or xml file.
    pub (super) current_build_step: BuildSteps,
    pub (super) build_status: BuildStatus,
    pub not_found_paths: Vec<(BuildSteps, Vec<OYarn>)>,
    pub not_found_data: HashMap<String, BuildSteps>,
    pub not_found_models: HashMap<OYarn, BuildSteps>,
    pub not_found_data_ids: HashMap<MissingDataSource, BuildSteps>,
    pub(super) in_workspace: bool,
    pub dependencies: DependenciesTable,
    pub dependents: DependentsTable,
    pub processed_text_hash: u64,
    /// `from __future__ import annotations`: annotations are evaluated lazily (PEP 563).
    pub future_annotations: bool,
    /// Written annotations (`x: T`, `-> T`, parameter annotations), where a name is not used at run time.
    pub annotation_ranges: Vec<TextRange>,
    /// Bodies of the `if TYPE_CHECKING:` branches, where names declared only for type checking may be used.
    pub type_checking_ranges: Vec<TextRange>,
    /// Values of `type X = ...` and PEP 695 bounds, evaluated lazily at run time.
    pub lazy_type_ranges: Vec<TextRange>,
    /// Imports and shadows of `typing`/`typing_extensions` and `TYPE_CHECKING` at module level.
    pub typing_aliases: TypingAliases,
    /// Names assigned at run time through `global`/`nonlocal`, by the scope they write to (the source file for
    /// `global`, the nearest enclosing function for `nonlocal`); suppresses OLS01012 in that scope.
    pub runtime_declared_names: HashMap<SymbolKey, HashSet<OYarn>>,
    pub noqas: NoqaInfo,

    //Trait SymbolMgr
    pub sections: Vec<SectionRange>,

    // parent / child symbols
    parent: NamespaceKey,
    pub(super) symbols: HashMap<OYarn, SectionSymbols>,
    pub(super) fs_symbols: HashMap<OYarn, SymbolKey>,
    pub(super) data_file_symbols: HashMap<String, SourceFileKey>,
    pub(super) js_symbols: HashMap<String, JsFileKey>,
}

impl ModuleSymbol {

    pub fn new(name: &str, dir_path: &Path, parent: NamespaceKey, is_external: bool) -> Self {
        let path = dir_path.sanitize();
        let dir_name = oyarn!("{}", dir_path.with_extension("").components().next_back().unwrap().as_os_str().to_str().unwrap());
        let depends = if dir_name == "base" {
            vec![]
        } else {
            vec![(OYarn::from("base"), TextRange::default())]
        };
        let mut module = ModuleSymbol {
            name: oyarn!("{}", name),
            path: path.clone(),
            init_path: dir_path.join("__init__.py").sanitize(),
            is_external,
            not_found_paths: vec![],
            not_found_data: HashMap::default(),
            not_found_models: HashMap::default(),
            not_found_data_ids: HashMap::default(),
            in_workspace: false,
            root_path: path,
            loaded: false,
            module_name: OYarn::from(""),
            xml_ids: HashMap::default(),
            dir_name,
            depends,
            all_depends: HashSet::default(),
            data: Vec::new(),
            parent,
            fs_symbols: HashMap::default(),
            current_build_step: BuildSteps::ARCH,
            build_status: BuildStatus::PENDING,
            sections: vec![],
            symbols: HashMap::default(),
            dependencies: DependenciesTable::default(),
            dependents: DependentsTable::default(),
            processed_text_hash: 0,
            future_annotations: false,
            annotation_ranges: vec![],
            type_checking_ranges: vec![],
            lazy_type_ranges: vec![],
            typing_aliases: TypingAliases::default(),
            runtime_declared_names: HashMap::default(),
            noqas: NoqaInfo::None,
            data_file_symbols: HashMap::default(),
            js_symbols: HashMap::default(),
        };
        module._init_symbol_mgr();
        module
    }

    pub fn module_symbols(&self) -> &HashMap<OYarn, SymbolKey> {
        &self.fs_symbols
    }

    pub fn data(&self) -> &[(String, TextRange)] {
        &self.data
    }

    pub fn data_file_symbols(&self) -> &HashMap<String, SourceFileKey> {
        &self.data_file_symbols
    }

    pub fn js_symbols(&self) -> &HashMap<String, JsFileKey> {
        &self.js_symbols
    }

    pub fn parent(&self) -> NamespaceKey {
        self.parent
    }

    /// Whether `dir_name` is installed whenever the module is: the module itself, one of its
    /// dependencies, or an `auto_install` module they trigger (`project_purchase_stock` always
    /// has `purchase_stock`, which `auto_install`s with `purchase` and `stock`).
    /// Whether Odoo installs `dir_name` with the module: one of its dependencies, or of what
    /// installing them installs (`installed_with`).
    /// Whether the module depends on `dir_name` by the `depends` of the manifests, recursively: `dir_name` is loaded
    /// before it, and its classes come before in the models they share.
    pub fn depends_on(symbol_table: &SymbolTable, module_key: ModuleKey, dir_name: &OYarn) -> bool {
        symbol_table[module_key].all_depends.contains(dir_name)
    }

    pub fn is_in_deps(symbol_table: &SymbolTable, module_key: ModuleKey, dir_name: &OYarn) -> bool {
        let module = &symbol_table[module_key];
        module.dir_name == *dir_name || module.all_depends.contains(dir_name)
            || (!symbol_table.auto_install_modules.is_empty() && Self::installed_with(symbol_table, module).contains(dir_name))
    }

    /// What Odoo installs with the module (`button_install`): its dependencies, recursively, then
    /// the `auto_install` modules whose trigger is installed, with their own dependencies
    /// (`account` installs `account_payment`, `auto_install: ['account']`, and so `payment`, which
    /// it depends on), until nothing is added. From the manifests of the loaded modules; cached
    /// until one of them changes.
    fn installed_with(symbol_table: &SymbolTable, module: &ModuleSymbol) -> std::sync::Arc<HashSet<OYarn>> {
        let generation = symbol_table.manifests_generation;
        if let Some((computed_at, set)) = symbol_table.installed_with_cache.borrow().get(&module.dir_name)
            && *computed_at == generation
        {
            return set.clone();
        }
        let roots: Vec<OYarn> = std::iter::once(module.dir_name.clone()).chain(module.all_depends.iter().cloned()).collect();
        let installed = std::sync::Arc::new(Self::installed_with_all(symbol_table, &roots));
        symbol_table.installed_with_cache.borrow_mut().insert(module.dir_name.clone(), (generation, installed.clone()));
        installed
    }

    /// What Odoo installs with the modules `roots` together (see `installed_with`), from the
    /// manifests of the loaded modules.
    pub fn installed_with_all(symbol_table: &SymbolTable, roots: &[OYarn]) -> HashSet<OYarn> {
        let mut installed: HashSet<OYarn> = HashSet::default();
        let add = |installed: &mut HashSet<OYarn>, name: &OYarn| {
            let mut stack = vec![name.clone()];
            while let Some(name) = stack.pop() {
                if installed.insert(name.clone())
                    && let Some(depends) = symbol_table.module_depends.get(&name)
                {
                    stack.extend(depends.iter().cloned());
                }
            }
        };
        add(&mut installed, &OYarn::from("base"));
        for root in roots {
            add(&mut installed, root);
        }
        loop {
            let triggered: Vec<OYarn> = symbol_table.auto_install_modules.iter()
                .filter(|(name, triggers)| !installed.contains(*name) && triggers.iter().all(|t| installed.contains(t)))
                .map(|(name, _)| name.clone())
                .collect();
            if triggered.is_empty() {
                break;
            }
            for name in triggered.iter() {
                add(&mut installed, name);
            }
        }
        installed
    }

    pub fn get_all_depends(&self) -> &HashSet<OYarn> {
        &self.all_depends
    }

    pub fn insert_xml_id(symbol_table: &mut SymbolTable, target: ModuleKey, xml_id: OYarn, xml_data: XmlId) {
        symbol_table[target].xml_ids.entry(xml_id).or_default().insert(xml_data);
    }

    //given an xml_id without "module." part, return all XmlData that declare it ("this_module.xml_id"), regardless of the module declaring it.
    pub fn get_xml_id(symbol_table: &SymbolTable, target: ModuleKey, xml_id: &str) -> Option<WeakSet<XmlId>> {
        let target_module = &symbol_table[target];
        target_module.xml_ids.get(xml_id).cloned()
    }

}
