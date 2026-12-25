pub mod buildable;
pub mod class_symbol;
pub mod compiled_symbol;
pub mod csv_file_symbol;
pub mod disk_dir_symbol;
pub mod file_symbol;
pub mod function_symbol;
pub mod js_file_symbol;
pub mod module_symbol;
pub mod namespace_symbol;
pub mod package_symbol;
pub mod root_symbol;
pub mod variable_symbol;
pub mod xml;
pub mod lifecycle;
pub mod symbol_mgr;
pub mod dependency_mgr;
pub mod metrics;
pub mod parents;
mod ext_symbol_store;

use crate::{constants::OYarn, core::{symbols::{
    ClassSymbol, CompiledSymbol, CsvFileSymbol, DiskDirSymbol, FileSymbol, FunctionSymbol, JsFileSymbol, ModuleSymbol, NamespaceSymbol, PythonPackageSymbol, RootSymbol, VariableSymbol, XmlFileSymbol, storage::xml::{xml_asset_symbol::XmlAssetSymbol, xml_delete_symbol::XmlDeleteSymbol, xml_field_symbol::XmlFieldSymbol, xml_menuitem_symbol::XmlMenuItemSymbol, xml_record_symbol::XmlRecordSymbol, xml_template_symbol::XmlTemplateSymbol}, symbol_keys::{
        ClassKey, CompiledKey, CsvFileKey, DiskDirKey, FileKey, FunctionKey, JsFileKey, KeyValidator, ModuleKey, NamespaceKey, PythonPackageKey, RootKey, VariableKey, Wk, XmlAssetKey, XmlDeleteKey, XmlFieldKey, XmlFileKey, XmlMenuItemKey, XmlRecordKey, XmlTemplateKey
    }
}}};
use duplicate::duplicate;
#[cfg(test)]
use duplicate::duplicate_item;
use ext_symbol_store::ExtSymbolStore;
use slotmap::{SlotMap, SparseSecondaryMap};
use std::ops::{Index, IndexMut};
pub use parents::{FileContentParent, FileSystemSymbolParent, JsFileParent, XmlDataParent, XmlFieldParent};

#[derive(Debug, Clone)]
pub struct SymbolTable {
    /// The places of a Python file that reference a model (`ReferenceIndexHit`), dropped when the file or one of its functions
    /// is to be built again.
    pub reference_index: crate::utils::HashMap<crate::core::symbols::symbol_keys::SourceFileKey, std::sync::Arc<Vec<crate::features::references::ReferenceIndexHit>>>,
    /// How many times the index of a file was dropped.
    pub reference_index_resets: u64,
    /// What the Python files give for the members of a name (`MemberFileIndex`), per name searched. It holds
    /// symbols, and what an expression gives may change with any symbol: dropped as a whole when a file is to be
    /// built again, a symbol removed or a file added (`drop_member_index`).
    pub member_index: crate::utils::HashMap<crate::features::references::MemberIndexKey, crate::features::references::MemberNameIndex>,
    /// How many times `member_index` was dropped.
    pub member_index_drops: u64,
    /// Counts the reads of `member_index`: the least recently read name is dropped first.
    pub member_index_reads: u64,
    // slotmaps per symbol type
    roots: SlotMap<RootKey, RootSymbol>,
    disk_dirs: SlotMap<DiskDirKey, DiskDirSymbol>,
    namespaces: SlotMap<NamespaceKey, NamespaceSymbol>,
    python_packages: SlotMap<PythonPackageKey, PythonPackageSymbol>,
    modules: SlotMap<ModuleKey, ModuleSymbol>,
    files: SlotMap<FileKey, FileSymbol>,
    compiled: SlotMap<CompiledKey, CompiledSymbol>,
    classes: SlotMap<ClassKey, ClassSymbol>,
    functions: SlotMap<FunctionKey, FunctionSymbol>,
    variables: SlotMap<VariableKey, VariableSymbol>,
    xml_files: SlotMap<XmlFileKey, XmlFileSymbol>,
    csv_files: SlotMap<CsvFileKey, CsvFileSymbol>,
    xml_records: SlotMap<XmlRecordKey, XmlRecordSymbol>,
    xml_fields: SlotMap<XmlFieldKey, XmlFieldSymbol>,
    xml_menuitems: SlotMap<XmlMenuItemKey, XmlMenuItemSymbol>,
    xml_templates: SlotMap<XmlTemplateKey, XmlTemplateSymbol>,
    xml_assets: SlotMap<XmlAssetKey, XmlAssetSymbol>,
    xml_deletes: SlotMap<XmlDeleteKey, XmlDeleteSymbol>,
    js_files: SlotMap<JsFileKey, JsFileSymbol>,
    // external symbols
    ext_symbols: ExtSymbolStore,
    // secondary slotmaps
    xml_declared_models: SparseSecondaryMap<XmlRecordKey, OYarn>,
    /// The `auto_install` modules, by directory name: what installs them (`depends` for
    /// `auto_install: True`, the modules listed otherwise). See `ModuleSymbol::is_in_deps`.
    pub(crate) auto_install_modules: crate::utils::HashMap<OYarn, Vec<OYarn>>,
    /// The `depends` of the manifest of each loaded module, by directory name.
    pub(crate) module_depends: crate::utils::HashMap<OYarn, Vec<OYarn>>,
    /// Changes at each change of `auto_install_modules` or `module_depends`.
    pub(crate) manifests_generation: u64,
    /// `ModuleSymbol::installed_with` of each module, with the generation it was computed at.
    pub(crate) installed_with_cache: std::cell::RefCell<crate::utils::HashMap<OYarn, InstalledWith>>,
    /// The XML ids (`module.id`) that exist without being declared in the data of a module.
    pub(crate) dynamic_xml_ids: crate::core::dynamic_xml_ids::DynamicXmlIds,
    /// The classes with an f-string `_name` (`_name = f'export.{name}'` in a loop), with its literal prefix: the models
    /// they declare exist, under names the server does not evaluate. A class that is gone declares none.
    pub(crate) dynamic_model_prefixes: Vec<(Wk<ClassKey>, OYarn)>,
    /// The fields that code adds to the classes with `setattr` and `__set_name__`.
    pub(crate) runtime_fields: crate::core::runtime_fields::RuntimeFields,
    /// The order in which the files began their first build, by path: that of the imports a fresh server follows.
    /// A rebuild of the files of a cycle of `*` imports starts where the imports entered it (`BuildScheduler::pop_item`).
    arch_orders: crate::utils::HashMap<String, u32>,
    /// What the open files out of the workspace import, kept from one edit to the next.
    pub(crate) import_closure: std::cell::RefCell<Option<lifecycle::ImportClosure>>,
}

/// What installing a module installs (`ModuleSymbol::installed_with`), with the
/// `manifests_generation` it was computed at.
pub(crate) type InstalledWith = (u64, std::sync::Arc<crate::utils::HashSet<OYarn>>);

impl Default for SymbolTable {
    fn default() -> Self {
        Self::new()
    }
}

impl SymbolTable {
    pub fn new() -> Self {
        Self {
            reference_index: Default::default(),
            reference_index_resets: 0,
            member_index: Default::default(),
            member_index_drops: 0,
            member_index_reads: 0,
            roots: SlotMap::with_key(),
            disk_dirs: SlotMap::with_key(),
            namespaces: SlotMap::with_key(),
            python_packages: SlotMap::with_key(),
            modules: SlotMap::with_key(),
            files: SlotMap::with_key(),
            compiled: SlotMap::with_key(),
            classes: SlotMap::with_key(),
            functions: SlotMap::with_key(),
            variables: SlotMap::with_key(),
            xml_files: SlotMap::with_key(),
            csv_files: SlotMap::with_key(),
            xml_records: SlotMap::with_key(),
            xml_fields: SlotMap::with_key(),
            xml_menuitems: SlotMap::with_key(),
            xml_templates: SlotMap::with_key(),
            xml_assets: SlotMap::with_key(),
            xml_deletes: SlotMap::with_key(),
            js_files: SlotMap::with_key(),
            ext_symbols: ExtSymbolStore::new(),
            xml_declared_models: SparseSecondaryMap::new(),
            auto_install_modules: crate::utils::HashMap::default(),
            module_depends: crate::utils::HashMap::default(),
            manifests_generation: 0,
            installed_with_cache: Default::default(),
            dynamic_xml_ids: Default::default(),
            dynamic_model_prefixes: vec![],
            runtime_fields: Default::default(),
            arch_orders: Default::default(),
            import_closure: Default::default(),
        }
    }

    /// `path` begins a build: the first time, it takes the next place in the order of the builds.
    pub(crate) fn note_arch_order(&mut self, path: &str) {
        if !self.arch_orders.contains_key(path) {
            let next = self.arch_orders.len() as u32;
            self.arch_orders.insert(path.to_string(), next);
        }
    }

    /// The place of `file` in the order of the first builds (`u32::MAX` for one not built yet).
    pub(crate) fn arch_order(&self, file: crate::core::symbols::symbol_keys::SourceFileKey) -> u32 {
        self.arch_orders.get(self.file_path(file)).copied().unwrap_or(u32::MAX)
    }

    pub(crate) fn add_dynamic_model_prefix(&mut self, class: ClassKey, prefix: OYarn) {
        let mut prefixes = std::mem::take(&mut self.dynamic_model_prefixes);
        prefixes.retain(|(class, _)| !class.is_expired(self));
        prefixes.push((class.into(), prefix));
        self.dynamic_model_prefixes = prefixes;
    }

    pub fn pre_allocate(&mut self) {
        // Example code
        // self.files.reserve(7000);
        // self.packages.reserve(2200);
        // self.classes.reserve(14000);
        // self.functions.reserve(80000);
        // self.variables.reserve(450000);
        // self.xml_files.reserve(3200);
    }

    /// Iterate every XML template symbol — the only whole-set read access (the slotmap is
    /// private). Used by reverse lookups without a dedicated index (template-name refs).
    pub fn iter_xml_templates(&self) -> impl Iterator<Item = (XmlTemplateKey, &XmlTemplateSymbol)> {
        self.xml_templates.iter()
    }

    /// Every class: the reverse lookups of the hierarchies (`features/hierarchy.rs`).
    pub fn iter_all_classes(&self) -> impl Iterator<Item = ClassKey> + '_ {
        self.classes.keys()
    }
}

/*
    Implement Index IndexMut and KeyValidator for each symbol type.
    Allows to access symbols like symbol_table[file_key].

    E.g.:

    let symbol_table: SymbolTable = ...;
    let file_key: FileKey = ...;
    let class_key: ClassKey = ...;

    let file_symbol: &FileSymbol = &symbol_table[file_key];
    let class_symbol: &ClassSymbol = &symbol_table[class_key];

    (type annotations not needed, it's here just to show the return type of the indexing operation)

    Indexing only works for the specific keys (FileKey, ClassKey, etc), not for the generic SymbolKey.
    You can use SymbolTable methods like name, parent, etc that operate on SymbolKey.
 */

duplicate!{
    [
        key output field;
        [RootKey] [RootSymbol] [roots];
        [DiskDirKey] [DiskDirSymbol] [disk_dirs];
        [NamespaceKey] [NamespaceSymbol] [namespaces];
        [PythonPackageKey] [PythonPackageSymbol] [python_packages];
        [ModuleKey] [ModuleSymbol] [modules];
        [FileKey] [FileSymbol] [files];
        [CompiledKey] [CompiledSymbol] [compiled];
        [ClassKey] [ClassSymbol] [classes];
        [FunctionKey] [FunctionSymbol] [functions];
        [VariableKey] [VariableSymbol] [variables];
        [XmlFileKey] [XmlFileSymbol] [xml_files];
        [XmlRecordKey] [XmlRecordSymbol] [xml_records];
        [XmlFieldKey] [XmlFieldSymbol] [xml_fields];
        [XmlMenuItemKey] [XmlMenuItemSymbol] [xml_menuitems];
        [XmlTemplateKey] [XmlTemplateSymbol] [xml_templates];
        [XmlAssetKey] [XmlAssetSymbol] [xml_assets];
        [XmlDeleteKey] [XmlDeleteSymbol] [xml_deletes];
        [CsvFileKey] [CsvFileSymbol] [csv_files];
        [JsFileKey] [JsFileSymbol] [js_files];
    ]
    impl Index<key> for SymbolTable {
        type Output = output;
        fn index(&self, k: key) -> &output {
            &self.field[k]
        }
    }

    impl IndexMut<key> for SymbolTable {
        fn index_mut(&mut self, k: key) -> &mut output {
            &mut self.field[k]
        }
    }

    impl KeyValidator<key> for SymbolTable {
        fn is_key_valid(&self, k: key) -> bool {
            self.field.contains_key(k)
        }
    }
}


#[cfg(test)]
#[duplicate_item(
    method_name                    field;
    [assert_no_orphans_in_roots]            [roots];
    [assert_no_orphans_in_disk_dirs]        [disk_dirs];
    [assert_no_orphans_in_namespaces]       [namespaces];
    [assert_no_orphans_in_python_packages]  [python_packages];
    [assert_no_orphans_in_modules]          [modules];
    [assert_no_orphans_in_files]            [files];
    [assert_no_orphans_in_compiled]         [compiled];
    [assert_no_orphans_in_classes]          [classes];
    [assert_no_orphans_in_functions]        [functions];
    [assert_no_orphans_in_variables]        [variables];
    [assert_no_orphans_in_xml_files]        [xml_files];
    [assert_no_orphans_in_csv_files]        [csv_files];
    [assert_no_orphans_in_xml_records]      [xml_records];
    [assert_no_orphans_in_xml_fields]       [xml_fields];
    [assert_no_orphans_in_xml_menuitems]    [xml_menuitems];
    [assert_no_orphans_in_xml_templates]    [xml_templates];
    [assert_no_orphans_in_xml_assets]       [xml_assets];
    [assert_no_orphans_in_xml_deletes]      [xml_deletes];
    [assert_no_orphans_in_js_files]         [js_files];
)]
impl SymbolTable {
    fn method_name(&self) {
        for (key, _) in self.field.iter() {
            if let Some(parent) = self.parent(key) {
                assert!(
                    self.is_key_valid(parent),
                    "{key:?} outlived its parent {parent:?}",
                );
            }
        }
    }
}

#[cfg(test)]
impl SymbolTable {
    /// Assert that no symbol outlived its parent, i.e. that a removal took its whole
    /// subtree with it.
    ///
    /// Reads each symbol's own parent field and never `children()`, so that a family
    /// missing from `register_parent_families!` cannot hide from this.
    pub(super) fn assert_no_orphans(&self) {
        self.assert_no_orphans_in_roots();
        self.assert_no_orphans_in_disk_dirs();
        self.assert_no_orphans_in_namespaces();
        self.assert_no_orphans_in_python_packages();
        self.assert_no_orphans_in_modules();
        self.assert_no_orphans_in_files();
        self.assert_no_orphans_in_compiled();
        self.assert_no_orphans_in_classes();
        self.assert_no_orphans_in_functions();
        self.assert_no_orphans_in_variables();
        self.assert_no_orphans_in_xml_files();
        self.assert_no_orphans_in_csv_files();
        self.assert_no_orphans_in_xml_records();
        self.assert_no_orphans_in_xml_fields();
        self.assert_no_orphans_in_xml_menuitems();
        self.assert_no_orphans_in_xml_templates();
        self.assert_no_orphans_in_xml_assets();
        self.assert_no_orphans_in_xml_deletes();
        self.assert_no_orphans_in_js_files();
    }
}

impl SymbolTable {
    /// Release the spare capacity of the per-symbol vectors and maps. Building pushes
    /// into `Vec`s that grow by doubling (an evaluation list of 1 element has room for
    /// 4) and maps that keep their high-water mark; on Odoo 20.0 that slack was over
    /// 100 MB. Called after build phases; O(number of symbols), no reallocation when
    /// a container is already tight.
    pub fn shrink_to_fit(&mut self) {
        fn shrink_sections(sections: &mut Vec<symbol_mgr::SectionRange>) {
            sections.shrink_to_fit();
        }
        fn shrink_symbols(symbols: &mut crate::utils::HashMap<OYarn, symbol_mgr::SectionSymbols>) {
            for v in symbols.values_mut() {
                v.shrink_to_fit();
            }
            symbols.shrink_to_fit();
        }
        for v in self.variables.values_mut() {
            v.evaluations.shrink_to_fit();
        }
        fn shrink_typing_metadata(
            annotation_ranges: &mut Vec<ruff_text_size::TextRange>,
            type_checking_ranges: &mut Vec<ruff_text_size::TextRange>,
            lazy_type_ranges: &mut Vec<ruff_text_size::TextRange>,
            typing_aliases: &mut crate::core::static_condition::TypingAliases,
            runtime_declared_names: &mut crate::utils::HashMap<crate::core::symbols::symbol_keys::SymbolKey, crate::utils::HashSet<OYarn>>,
        ) {
            annotation_ranges.shrink_to_fit();
            type_checking_ranges.shrink_to_fit();
            lazy_type_ranges.shrink_to_fit();
            typing_aliases.shrink_to_fit();
            for names in runtime_declared_names.values_mut() {
                names.shrink_to_fit();
            }
            runtime_declared_names.shrink_to_fit();
        }
        for f in self.functions.values_mut() {
            f.evaluations.shrink_to_fit();
            f.args.shrink_to_fit();
            f.diagnostics.shrink_to_fit();
            if let Some(scope) = f.typing_scope.as_deref_mut() {
                scope.shrink_to_fit();
            }
            shrink_sections(&mut f.sections);
            shrink_symbols(&mut f.symbols);
        }
        for c in self.classes.values_mut() {
            c.bases.shrink_to_fit();
            shrink_sections(&mut c.sections);
            shrink_symbols(&mut c.symbols);
        }
        for f in self.files.values_mut() {
            shrink_typing_metadata(
                &mut f.annotation_ranges,
                &mut f.type_checking_ranges,
                &mut f.lazy_type_ranges,
                &mut f.typing_aliases,
                &mut f.runtime_declared_names,
            );
            shrink_sections(&mut f.sections);
            shrink_symbols(&mut f.symbols);
        }
        for m in self.modules.values_mut() {
            shrink_typing_metadata(
                &mut m.annotation_ranges,
                &mut m.type_checking_ranges,
                &mut m.lazy_type_ranges,
                &mut m.typing_aliases,
                &mut m.runtime_declared_names,
            );
            shrink_sections(&mut m.sections);
            shrink_symbols(&mut m.symbols);
        }
        for p in self.python_packages.values_mut() {
            shrink_typing_metadata(
                &mut p.annotation_ranges,
                &mut p.type_checking_ranges,
                &mut p.lazy_type_ranges,
                &mut p.typing_aliases,
                &mut p.runtime_declared_names,
            );
            shrink_sections(&mut p.sections);
            shrink_symbols(&mut p.symbols);
        }
    }
}
