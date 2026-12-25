//! Symbol creation and destruction.

//! All slotmap insertions/removals and parent/child relationship mutations are
//! centralized here.
//!
//! The `symbols` and `module_symbols` fields on variant structs
//! are `pub(super)`, so only code within the storage module can mutate them.
//! Combined with private slotmaps, this guarantees that `parent`, `symbols`, and
//! `module_symbols` always hold valid keys — they can be trusted without validity
//! checks, unlike keys stored elsewhere (as Weak).

use crate::core::symbols::symbol_table_impl::MemberCache;
use crate::{
    constants::{BuildSteps, OYarn, PackageType, SymType}, core::{
        entry_point::{EntryPointToken, EntryPointKey, EntryPointMgr}, odoo::SyncOdoo, symbols::{
            ClassSymbol, CompiledSymbol, CsvFileSymbol, Dependencies, DiskDirSymbol, FileSymbol, FunctionSymbol, JsFileSymbol, ModuleSymbol, NamespaceSymbol, PythonPackageSymbol, RootSymbol, SymbolTable, VariableSymbol, XmlFileSymbol, storage::{
                FileContentParent, FileSystemSymbolParent, JsFileParent, XmlDataParent, XmlFieldParent, xml::{
                    xml_asset_symbol::XmlAssetSymbol, xml_delete_symbol::XmlDeleteSymbol,
                    xml_field_symbol::XmlFieldSymbol, xml_menuitem_symbol::XmlMenuItemSymbol,
                    xml_record_symbol::XmlRecordSymbol, xml_template_symbol::XmlTemplateSymbol,
                },
            }, symbol_keys::{
                ClassKey, CompiledKey, CsvFileKey, DiskDirKey, FileKey, FileSystemSymbolKey, FunctionKey, JsFileKey, KeyValidator, ModuleKey, NamespaceKey, PythonPackageKey, RootKey, SourceFileKey, SymbolKey, VariableKey, XmlAssetKey, XmlDeleteKey, XmlFieldKey, XmlFileKey, XmlMenuItemKey, XmlRecordKey, XmlTemplateKey,
            },
        },
    }, oyarn, threads::SessionInfo, utils::{HashMap, HashSet},
};
use ruff_text_size::{TextRange, TextSize};
use std::{ops::Range, path::Path};

#[derive(Debug)]
pub struct NameTakenError(pub SymbolKey);

/// What the open files out of the workspace import out of the workspace, directly or not, kept from one edit to the
/// next (`SymbolTable::importers_out_of_workspace`). It is made again when the open files change, when one of the
/// import variables it read or one of the symbols they give is removed, or when a file it read is built again.
#[derive(Debug, Clone, Default)]
pub(crate) struct ImportClosure {
    /// The open files it starts from.
    roots: HashSet<SourceFileKey>,
    /// Each file reached, with the files it imports from and whether it imports `*` from them.
    reached: HashMap<SourceFileKey, Vec<(SourceFileKey, bool)>>,
    /// The import variables read, and the symbols they give.
    symbols: Vec<SymbolKey>,
    /// The files reached and the files they import from.
    files: HashSet<SourceFileKey>,
}

impl SymbolTable {

    // ===== Symbol creation methods ======

    /// Creates the `RootSymbol` owned by a newly created `EntryPoint`. Only callable from
    /// `EntryPointMgr::create_entry_point` (gated by `EntryPointToken`), which patches the
    /// entry point's `root` field with the returned key right after.
    pub(crate) fn insert_root(&mut self, entry_key: EntryPointKey, _: EntryPointToken) -> RootKey {
        self.roots.insert(RootSymbol::new(entry_key))
    }

    // Create a sub-symbol that is representing a file
    pub fn add_new_file(&mut self, parent: FileSystemSymbolParent, name: &str, path: &str) -> Result<FileKey, NameTakenError> {
        self.check_fs_symbol_name_vacant(parent, name)?;
        let is_external = self.is_external(parent.into());
        let file_symbol = FileSymbol::new(name, path, parent, is_external);
        let file_key = self.files.insert(file_symbol);
        self.add_to_parent_fs_symbols(parent, file_key.into(), name, path);
        Ok(file_key)
    }

    //Create a sub-symbol that is representing a package
    pub fn add_new_python_package(&mut self, parent: FileSystemSymbolParent, name: &str, path: &str, i_ext: &'static str) -> Result<PythonPackageKey, NameTakenError> {
        self.check_fs_symbol_name_vacant(parent, name)?;
        let is_external = self.is_external(parent.into());
        let package_symbol = PythonPackageSymbol::new(name, path, parent, is_external, i_ext);
        let package_key = self.python_packages.insert(package_symbol);
        self.add_to_parent_fs_symbols(parent, package_key.into(), name, path);
        Ok(package_key)
    }

    pub fn add_new_namespace(&mut self, parent: FileSystemSymbolParent, name: &str, path: &str) -> Result<NamespaceKey, NameTakenError> {
        self.check_fs_symbol_name_vacant(parent, name)?;
        let is_external = self.is_external(parent.into());
        let namespace_symbol = NamespaceSymbol::new(name, vec![path.to_string()], parent, is_external);
        let namespace_key = self.namespaces.insert(namespace_symbol);
        self.add_to_parent_fs_symbols(parent, namespace_key.into(), name, path);
        Ok(namespace_key)
    }

    pub fn add_new_disk_dir(&mut self, parent: FileSystemSymbolParent, name: &str, path: &str) -> Result<DiskDirKey, NameTakenError> {
        self.check_fs_symbol_name_vacant(parent, name)?;
        let is_external = self.is_external(parent.into());
        let disk_dir_symbol = DiskDirSymbol::new(name, path, parent, is_external);
        let disk_dir_key = self.disk_dirs.insert(disk_dir_symbol);
        self.add_to_parent_fs_symbols(parent, disk_dir_key.into(), name, path);
        Ok(disk_dir_key)
    }

    pub fn add_new_compiled(&mut self, parent: FileSystemSymbolParent, name: &str, path: &str) -> Result<CompiledKey, NameTakenError> {
        self.check_fs_symbol_name_vacant(parent, name)?;
        let is_external = self.is_external(parent.into());
        let compiled_symbol = CompiledSymbol::new(name, path, parent, is_external);
        let compiled_key = self.compiled.insert(compiled_symbol);
        self.add_to_parent_fs_symbols(parent, compiled_key.into(), name, path);
        Ok(compiled_key)
    }

    pub fn add_new_module_package(session: &mut SessionInfo, parent: NamespaceKey, name: &str, path: &Path) -> Result<ModuleKey, NameTakenError> {
        session.st().check_fs_symbol_name_vacant(parent.into(), name)?;
        let is_external = session.sync_odoo.symbol_table.is_external(parent.into());
        let module = ModuleSymbol::new(name, path, parent, is_external);
        let path_str = module.path.clone();
        let module_key = session.st_mut().modules.insert(module);
        session.st_mut().add_to_parent_fs_symbols(parent.into(), module_key.into(), name, &path_str);
        ModuleSymbol::load_manifest_content(session, module_key);
        Ok(module_key)
    }

    pub fn add_new_variable(&mut self, parent: impl Into<SymbolKey>, name: &str, range: TextRange) -> VariableKey {
        let parent = parent.into();
        let is_external = self.is_external(parent);
        let parent = FileContentParent::try_from(parent).expect("parent should be FileContentParent");
        let variable_symbol = VariableSymbol::new(name, parent, range, is_external);
        let variable_key = self.variables.insert(variable_symbol);
        parent.add_child(self, name, variable_key.into(), range.start().to_u32());
        variable_key
    }

    pub fn add_new_function(&mut self, parent: SymbolKey, name: &str, range: TextRange, body_start: TextSize) -> FunctionKey {
        let is_external = self.is_external(parent);
        let parent = FileContentParent::try_from(parent).expect("parent should be FileContentParent");
        let function_symbol = FunctionSymbol::new(name, parent, range, body_start, is_external);
        let function_key = self.functions.insert(function_symbol);
        parent.add_child(self, name, function_key.into(), range.start().to_u32());
        function_key
    }

    pub fn add_new_class(&mut self, parent: SymbolKey, name: &str, range: TextRange, body_start: TextSize) -> ClassKey {
        let is_external = self.is_external(parent);
        let parent = FileContentParent::try_from(parent).expect("parent should be FileContentParent");
        let class_symbol = ClassSymbol::new(name, parent, range, body_start, is_external);
        let class_key = self.classes.insert(class_symbol);
        parent.add_child(self, name, class_key.into(), range.start().to_u32());
        class_key
    }

    /// The entry of `add_new_unnamed_class` among the names of its parent, which no Python name can be.
    pub fn unnamed_class_entry(name: &str) -> String {
        format!("<{name}>")
    }

    /// A class that an expression makes (`namedtuple("Coord", "x y")`): it has a name, but gives it to nothing in
    /// `parent`, where another class or function may be called the same.
    pub fn add_new_unnamed_class(&mut self, parent: SymbolKey, name: &str, range: TextRange, body_start: TextSize) -> ClassKey {
        let is_external = self.is_external(parent);
        let parent = FileContentParent::try_from(parent).expect("parent should be FileContentParent");
        let class_key = self.classes.insert(ClassSymbol::new(name, parent, range, body_start, is_external));
        parent.add_child(self, &Self::unnamed_class_entry(name), class_key.into(), range.start().to_u32());
        class_key
    }

    pub fn add_new_xml_file(&mut self, parent: ModuleKey, name: &str, path: &str) -> Result<XmlFileKey, NameTakenError> {
        self.drop_member_index();
        self.check_data_symbol_path_vacant(parent, path)?;
        let parent_symbol = &self.modules[parent];
        let mut xml_file_symbol = XmlFileSymbol::new(name, path, parent, parent_symbol.is_external);
        xml_file_symbol.set_in_workspace(parent_symbol.in_workspace);
        let xml_file_key = self.xml_files.insert(xml_file_symbol);
        self.add_to_module_data_symbols(parent, path, xml_file_key.into());
        Ok(xml_file_key)
    }

    pub fn add_new_xml_record(&mut self, parent: XmlDataParent, model: (OYarn, Range<usize>) , xml_id: Option<OYarn>, range: TextRange) -> XmlRecordKey {
        let is_external = self.is_external(parent.into());
        let xml_record_sym = XmlRecordSymbol::new(
            model,
            xml_id,
            range,
            parent,
            is_external);
        let xml_record_key = self.xml_records.insert(xml_record_sym);
        parent.data_symbols_mut(self).insert(xml_record_key.into());
        xml_record_key
    }

    pub fn add_new_xml_menuitem(&mut self, parent: XmlFileKey, xml_id: Option<OYarn>, range: TextRange) -> XmlMenuItemKey {
        let is_external = self.is_external(parent.into());
        let xml_menuitem_sym = XmlMenuItemSymbol::new(xml_id, range, parent.into(), is_external);
        let xml_menuitem_key = self.xml_menuitems.insert(xml_menuitem_sym);
        self[parent].data_symbols.insert(xml_menuitem_key.into());
        xml_menuitem_key
    }

    pub fn add_new_xml_asset(&mut self, parent: XmlFileKey, xml_id: Option<OYarn>, range: TextRange) -> XmlAssetKey {
        let is_external = self.is_external(parent.into());
        let xml_asset_sym = XmlAssetSymbol::new(xml_id, range, parent.into(), is_external);
        let xml_asset_key = self.xml_assets.insert(xml_asset_sym);
        self[parent].data_symbols.insert(xml_asset_key.into());
        xml_asset_key
    }

    pub fn add_new_xml_delete(&mut self, parent: XmlFileKey, xml_id: Option<OYarn>, range: TextRange, model: OYarn) -> XmlDeleteKey {
        let is_external = self.is_external(parent.into());
        let xml_delete_sym = XmlDeleteSymbol::new(xml_id, range, model, parent.into(), is_external);
        let xml_delete_key = self.xml_deletes.insert(xml_delete_sym);
        self[parent].data_symbols.insert(xml_delete_key.into());
        xml_delete_key
    }

    pub fn add_new_xml_field(
        &mut self,
        parent: XmlFieldParent,
        field_name: &str,
        range: TextRange,
        text: Option<String>,
        text_range: Option<TextRange>,
        ref_key: Option<(String, TextRange)>,
    ) -> Result<XmlFieldKey, NameTakenError> {
        self.check_xml_field_name_vacant(parent, field_name)?;
        let is_external = self.is_external(parent.into());
        let xml_field_sym = XmlFieldSymbol::new(field_name, range, text, text_range, ref_key, parent, is_external);
        let xml_field_key = self.xml_fields.insert(xml_field_sym);
        self.add_field_to_xml_record(parent, xml_field_key, field_name);
        Ok(xml_field_key)
    }

    pub fn add_new_xml_template(&mut self, parent: XmlFileKey, name: Option<OYarn>, t_name: Option<(OYarn, TextRange)>, range: TextRange, is_web: bool) -> XmlTemplateKey {
        let is_external = self.is_external(parent.into());
        let xml_template_sym = XmlTemplateSymbol::new(name, t_name, range, parent.into(), is_web, is_external);
        let xml_template_key = self.xml_templates.insert(xml_template_sym);
        self[parent].data_symbols.insert(xml_template_key.into());
        xml_template_key
    }

    pub fn add_new_csv_file(&mut self, parent: ModuleKey, name: &str, path: &str) -> Result<CsvFileKey, NameTakenError> {
        self.drop_member_index();
        self.check_data_symbol_path_vacant(parent, path)?;
        let parent_symbol = &self.modules[parent];
        let mut csv_file_symbol = CsvFileSymbol::new(name, path, parent, parent_symbol.is_external);
        csv_file_symbol.set_in_workspace(parent_symbol.in_workspace);
        let csv_file_key = self.csv_files.insert(csv_file_symbol);
        self.add_to_module_data_symbols(parent, path, csv_file_key.into());
        Ok(csv_file_key)
    }

    pub fn add_new_js_file(&mut self, entry_point_mgr: &mut EntryPointMgr, parent: JsFileParent, name: &str, path: &str) -> Result<JsFileKey, NameTakenError> {
        self.check_js_symbol_path_vacant(parent, path)?;
        let mut js_file_symbol = JsFileSymbol::new(name, path, parent, self.is_external(parent.into()));
        js_file_symbol.set_in_workspace(self.in_workspace(parent.into()));
        let js_file_key = self.js_files.insert(js_file_symbol);
        self.add_to_parent_js_symbols(parent, path, js_file_key);
        ModuleSymbol::on_js_file_load(self, entry_point_mgr, js_file_key);
        Ok(js_file_key)
    }

    pub fn add_new_ext_symbol(
        &mut self,
        target: SymbolKey,
        name: &str,
        range: TextRange,
        owner: SymbolKey,
    ) -> VariableKey {
        // injected again by its owner, evaluated again: the same key (see `ExtSymbolStore::retired`)
        let mut reused = None;
        for variable in self.ext_symbols.take_retired(owner, target, name) {
            if reused.is_none() && self[variable].range == range {
                reused = Some(variable);
            } else {
                self.ext_symbols.retire(owner, target, name, variable);
            }
        }
        // the function that injected it was removed with the content of its file, built again: the file kept it aside
        // (`hand_over_ext_symbols`)
        if reused.is_none() && matches!(owner, SymbolKey::Function(_))
            && let Some(file) = self.get_file(owner).map(SymbolKey::from) {
                for variable in self.ext_symbols.take_retired(file, target, name) {
                    if reused.is_none() && self[variable].range == range {
                        reused = Some(variable);
                    } else {
                        self.ext_symbols.retire(file, target, name, variable);
                    }
                }
            }
        let (section, variable_key) = match reused {
            Some(variable) => {
                let parent = FileContentParent::try_from(owner).expect("ext symbol owner should be file-content parent");
                self[variable] = VariableSymbol::new(name, parent, range, self.is_external(target));
                let section = parent.as_symbol_mgr(self).get_section_index_for(range.start().to_u32());
                (section, variable)
            }
            None => self.create_ext_variable(target, name, range, owner),
        };
        self.ext_symbols.add(target, owner, name, section, variable_key);
        variable_key
    }

    /// The owner is evaluated again: the ext symbols it injected are not found any more, and those it injects
    /// again keep their key (see `ExtSymbolStore::retired`). The calls that add fields are read again too.
    pub(in crate::core::symbols) fn retire_ext_symbols(&mut self, owner: SymbolKey) {
        self.drop_member_index();
        if let Some(file) = owner.as_source_file_key() {
            self.runtime_fields.read_again(file);
        }
        for variable in self.ext_symbols.retire_owned(owner) {
            self.remove(variable.into());
        }
    }

    /// The content of `file` is removed to be built again: the ext symbols its functions injected are kept aside by
    /// the file, as those it injected itself (see `ExtSymbolStore::retired`), until its next reset.
    fn hand_over_ext_symbols(&mut self, file: FileContentParent) {
        let heir = SymbolKey::from(file);
        for function in self.iter_inner_functions(heir) {
            for variable in self.ext_symbols.hand_over(function.into(), heir) {
                self[variable].set_parent(file);
            }
        }
    }

    fn create_ext_variable(
        &mut self,
        target: SymbolKey,
        name: &str,
        range: TextRange,
        owner: SymbolKey,
    ) -> (u32, VariableKey) {
        // validate target can host an external symbol
        if !matches!(target.typ(),
            SymType::FILE | SymType::PACKAGE(PackageType::MODULE)
                | SymType::PACKAGE(PackageType::PYTHON_PACKAGE)
                | SymType::CLASS | SymType::FUNCTION | SymType::NAMESPACE
        ) {
            panic!("Impossible to add an external symbol to a {}", target.typ());
        }
        let parent = FileContentParent::try_from(owner).expect("ext symbol owner should be file-content parent");
        let variable_symbol = VariableSymbol::new(
            name,
            parent,
            range,
            self.is_external(target),
        );
        let variable_key = self.variables.insert(variable_symbol);
        let section = parent.as_symbol_mgr(self).get_section_index_for(range.start().to_u32());
        (section, variable_key)
    }

    // ====== Helpers for symbol creation ======
    fn panic_on_replaced_key(replaced: Option<impl Into<SymbolKey>>) {
        if replaced.is_some() { panic!("replaced key on insertion") }
    }

    fn check_fs_symbol_name_vacant(&self, parent: FileSystemSymbolParent, name: &str) -> Result<(), NameTakenError> {
        match parent.get_child(self, name) {
            Some(existing) => Err(NameTakenError(existing)),
            None => Ok(())
        }
    }

    fn check_data_symbol_path_vacant(&self, parent: ModuleKey, path: &str) -> Result<(), NameTakenError> {
        match self[parent].data_file_symbols.get(path).copied() {
            Some(existing) => Err(NameTakenError(existing.into())),
            None => Ok(())
        }
    }
 
    fn check_js_symbol_path_vacant(&self, parent: JsFileParent, path: &str) -> Result<(), NameTakenError> {
        match parent.js_symbols(self).get(path).copied() {
            Some(existing) => Err(NameTakenError(existing.into())),
            None => Ok(())
        }
    }

    fn check_xml_field_name_vacant(&self, parent: XmlFieldParent, name: &str) -> Result<(), NameTakenError> {
        match parent.fields(self).get(name).copied() {
            Some(existing) => Err(NameTakenError(existing.into())),
            None => Ok(())
        }
    }

    fn add_to_parent_fs_symbols(&mut self, parent: FileSystemSymbolParent, child: SymbolKey, name: &str, path: &str) {
        self.drop_member_index();
        // A compiled can only be a parent to another compiled
        if let FileSystemSymbolParent::Compiled(_) = parent && !matches!(child, SymbolKey::Compiled(_)) {
            panic!("Impossible to add a {} to a CompiledSymbol parent", child.typ());
        }
        let replaced_key = parent.add_fs_symbol(self, name, child, path);
        Self::panic_on_replaced_key(replaced_key);
    }

    fn remove_from_parent_fs_symbols(&mut self, parent: FileSystemSymbolParent, name: &str) {
        parent.remove_fs_symbol(self, name);
    }

    fn add_field_to_xml_record(&mut self, parent: XmlFieldParent, field: XmlFieldKey, name: &str) {
        let replaced_key = parent.fields_mut(self).insert(oyarn!("{}", name), field);
        Self::panic_on_replaced_key(replaced_key);
    }

    fn add_to_module_data_symbols(&mut self, parent: ModuleKey, path: &str, data_file: SourceFileKey) {
        let replaced_key = self.modules[parent].data_file_symbols.insert(path.to_string(), data_file);
        Self::panic_on_replaced_key(replaced_key);
    }
    
    fn remove_from_module_data_symbols(&mut self, parent: ModuleKey, path: &str) {
        self[parent].data_file_symbols.remove(path);
    }

    fn add_to_parent_js_symbols(&mut self, parent: JsFileParent, path: &str, js_key: JsFileKey) {
        let replaced_key = parent.js_symbols_mut(self).insert(path.to_string(), js_key);
        Self::panic_on_replaced_key(replaced_key);
    }

    fn remove_from_parent_js_symbols(&mut self, parent: JsFileParent, path: &str) {
        parent.js_symbols_mut(self).remove(path);
    }
    // ====== Symbol removal ======

    /// Remove `symbol` and its descendants, and clean up.
    /// WARNING: After this call, `symbol` and its descendants are no longer valid keys.
    pub fn unload(session: &mut SessionInfo, symbol: FileSystemSymbolKey) {
        MemberCache::clear(session);
        Self::unload_recursively(session, symbol.into());
        session.st_mut().unlink_from_parent(symbol);
        session.st_mut().remove(symbol.into());
    }

    /// The files that `file` imports from, each with whether it imports `*` from it. A name imported from a file that
    /// imports it in turn gives both files. The import variables read and the symbols they give are added to `read`.
    fn imported_files(&self, file: SourceFileKey, mut read: Option<&mut Vec<SymbolKey>>) -> Vec<(SourceFileKey, bool)> {
        let mut files = vec![];
        for (_, sections) in self.iter_symbols(file.into()) {
            for &symbol in sections.values().flatten() {
                let SymbolKey::Variable(variable) = symbol else { continue };
                let variable = &self[variable];
                if !variable.is_import_variable {
                    continue;
                }
                let is_star = variable.name.len() != variable.range.len().to_usize() && variable.range.len() == TextSize::new(1);
                // with what it is imported from there
                let mut imported = vec![symbol];
                let mut next = 0;
                while let Some(&symbol) = imported.get(next) {
                    next += 1;
                    let SymbolKey::Variable(variable) = symbol else { continue };
                    if self[variable].is_import_variable {
                        let found: Vec<_> = self[variable].evaluations.iter().filter_map(|evaluation| evaluation.symbol.get_symbol_ptr().upgrade_weak(self))
                            .filter(|found| !imported.contains(found)).collect();
                        imported.extend(found);
                    }
                }
                if let Some(read) = read.as_mut() {
                    read.extend_from_slice(&imported);
                }
                files.extend(imported.into_iter().filter_map(|symbol| self.get_file(symbol)).filter(|&from| from != file).map(|from| (from, is_star)));
            }
        }
        files
    }

    /// The files `roots` and what they import out of the workspace, directly or not, each once, with what each of them
    /// imports.
    fn import_closure(&self, roots: HashSet<SourceFileKey>) -> ImportClosure {
        let mut reached: HashMap<SourceFileKey, Vec<(SourceFileKey, bool)>> = HashMap::default();
        let mut symbols = vec![];
        let mut to_visit: Vec<SourceFileKey> = roots.iter().copied().collect();
        while let Some(file) = to_visit.pop() {
            if reached.contains_key(&file) {
                continue;
            }
            let imported = self.imported_files(file, Some(&mut symbols));
            to_visit.extend(imported.iter().map(|&(from, _)| from).filter(|&from| !reached.contains_key(&from) && !self.in_workspace(from.into())));
            reached.insert(file, imported);
        }
        let files = reached.iter().flat_map(|(&file, imported)| std::iter::once(file).chain(imported.iter().map(|&(from, _)| from))).collect();
        ImportClosure { roots, reached, symbols, files }
    }

    /// Whether `closure` is still what `import_closure` gives for `roots`: it starts from `roots`, and the files,
    /// import variables and symbols it read all exist. A build of a file it read drops it (`drop_import_closure_of`).
    fn is_import_closure_current(&self, closure: &ImportClosure, roots: &HashSet<SourceFileKey>) -> bool {
        closure.roots == *roots
            && closure.files.iter().all(|&file| self.is_key_valid(SymbolKey::from(file)))
            && closure.symbols.iter().all(|&symbol| self.is_key_valid(symbol))
    }

    /// `file` is to be built: what the open files import is walked again at the next edit when the walk read it.
    pub(crate) fn drop_import_closure_of(&mut self, file: SourceFileKey) {
        let closure = self.import_closure.get_mut();
        if closure.as_ref().is_some_and(|closure| closure.files.contains(&file)) {
            *closure = None;
        }
    }

    /// What the open files import is walked again at the next edit.
    pub(crate) fn drop_import_closure(&mut self) {
        *self.import_closure.get_mut() = None;
    }

    /// The classes of the files `open` and the classes these inherit, directly or not: for the file of each of them,
    /// the files of the classes it inherits directly. Classes in classes and functions are included.
    fn base_files_of_ancestors(&self, open: impl Iterator<Item = SourceFileKey>) -> HashMap<SourceFileKey, HashSet<SourceFileKey>> {
        let mut classes: Vec<ClassKey> = vec![];
        let mut to_visit: Vec<SymbolKey> = open.map(SymbolKey::from).collect();
        while let Some(symbol) = to_visit.pop() {
            if let SymbolKey::Class(class) = symbol {
                classes.push(class);
            }
            to_visit.extend(self.iter_symbols(symbol).flat_map(|(_, sections)| sections.values().flatten().copied())
                .filter(|child| matches!(child, SymbolKey::Class(_) | SymbolKey::Function(_))));
        }
        let mut seen: HashSet<ClassKey> = classes.iter().copied().collect();
        let mut base_files: HashMap<SourceFileKey, HashSet<SourceFileKey>> = HashMap::default();
        while let Some(class) = classes.pop() {
            let Some(file) = self.get_file(class.into()) else { continue };
            for base in self[class].bases.iter().filter_map(|base| base.upgrade(self)) {
                if let Some(base_file) = self.get_file(base.into()) {
                    base_files.entry(file).or_default().insert(base_file);
                }
                if seen.insert(base) {
                    classes.push(base);
                }
            }
        }
        base_files
    }

    /// The files out of the workspace that import from `unloaded`, with the step to build again: their own dependencies
    /// are not kept. Only those that files of the workspace depend on or use the models of (`of_models`), and those
    /// that the files out of the workspace open in the editor (`open`) import, directly or not. A file that imports `*`
    /// gets its names anew, so do those that import from it. Among the files an open file imports, directly or not,
    /// the evaluation goes on along class inheritance, not along every import: a file is evaluated again, and the
    /// files that import from it are looked at in turn, when one of its classes inherits a class of a file built or
    /// evaluated again, and a class of an open file is that class or inherits it, directly or not. Any other file is
    /// evaluated again only when it imports from `unloaded` and files of the workspace depend on it or use its models.
    /// `with_content`: what is in the package `unloaded` is unloaded with it.
    pub fn importers_out_of_workspace(&self, unloaded: FileSystemSymbolKey, with_content: bool, of_models: &HashSet<SourceFileKey>, open: &HashSet<SourceFileKey>) -> Vec<(SourceFileKey, BuildSteps)> {
        let unloaded = SymbolKey::from(unloaded);
        let is_unloaded = |file: SourceFileKey| SymbolKey::from(file) == unloaded || with_content && self.is_symbol_in_parents(file.into(), unloaded);
        // the open files out of the workspace and what they import out of the workspace, directly or not, each once,
        // with what each of them imports: the walk of the last call when nothing it read changed since
        let roots: HashSet<SourceFileKey> = open.iter().copied().filter(|&file| !is_unloaded(file) && !self.in_workspace(file.into())).collect();
        let mut closure = self.import_closure.borrow_mut();
        if !closure.as_ref().is_some_and(|closure| self.is_import_closure_current(closure, &roots)) {
            *closure = Some(self.import_closure(roots));
        }
        let closure = closure.as_ref().expect("made above");
        let reached = &closure.reached;
        // a file reached imports from a file out of the workspace only when that file is reached too: when no file
        // reached or imported from is unloaded, no file reached imports from the files built again here, and the
        // files reached are left out
        let reached_imports_unloaded = closure.files.iter().any(|&file| is_unloaded(file));
        // whether files of the workspace depend on the file or use its models
        let is_used = |file: SourceFileKey| of_models.contains(&file) || (0..3).any(|level| self.dependents(file)[level].iter().any(|dependents| !dependents.is_empty(self)));
        let candidates = self.files.keys().map(SourceFileKey::from)
            .chain(self.python_packages.keys().map(SourceFileKey::from))
            .chain(self.modules.keys().map(SourceFileKey::from))
            .filter(|file| !reached.contains_key(file))
            .filter(|&file| !self.in_workspace(file.into()))
            .filter(|&file| is_used(file));
        // for each imported file, the files that import from it, whether as `*`, and whether the file is used
        let mut importers: HashMap<SourceFileKey, Vec<(SourceFileKey, bool, bool)>> = HashMap::default();
        for file in candidates {
            for (from, is_star) in self.imported_files(file, None) {
                importers.entry(from).or_default().push((file, is_star, true));
            }
        }
        for (&file, imported) in reached.iter().filter(|_| reached_imports_unloaded) {
            let used = is_used(file);
            for &(from, is_star) in imported {
                importers.entry(from).or_default().push((file, is_star, used));
            }
        }
        // for the file of each class of the open files and of each class these inherit, directly or not, the files
        // of the classes it inherits directly
        let base_files = match reached_imports_unloaded {
            true => self.base_files_of_ancestors(reached.keys().copied().filter(|file| open.contains(file))),
            false => HashMap::default(),
        };
        let mut found: HashMap<SourceFileKey, BuildSteps> = HashMap::default();
        // the files whose importers are already looked at, the highest step first
        let mut followed: HashMap<SourceFileKey, BuildSteps> = HashMap::default();
        // each file to look at the importers of, with whether its names are built anew (`ARCH`) or only evaluated
        // again (`ARCH_EVAL`), which keeps its classes
        let mut renewed: Vec<(SourceFileKey, BuildSteps)> = importers.keys().copied().filter(|&imported| is_unloaded(imported))
            .map(|imported| (imported, BuildSteps::ARCH)).collect();
        while let Some((source, source_step)) = renewed.pop() {
            for &(file, is_star, used) in importers.get(&source).into_iter().flatten() {
                if is_unloaded(file) {
                    continue;
                }
                // a class that a class of an open file is or inherits, directly or not, and that inherits a class of
                // `source` is evaluated again with its file, and what imports from its file is looked at in turn:
                // inside what the open files import, this follows class inheritance, not every import; when the
                // names of `source` are built anew, a file
                // that imports `*` from it gets its names anew and is looked at in turn, and any other used file
                // is evaluated again alone
                let (step, follow) = if reached.contains_key(&file) && base_files.get(&file).is_some_and(|files| files.contains(&source)) {
                    (if is_star && source_step == BuildSteps::ARCH { BuildSteps::ARCH } else { BuildSteps::ARCH_EVAL }, true)
                } else if source_step != BuildSteps::ARCH {
                    continue;
                } else if is_star {
                    (BuildSteps::ARCH, true)
                } else if used {
                    (BuildSteps::ARCH_EVAL, false)
                } else {
                    continue;
                };
                let before = found.get(&file).copied();
                if before.is_none_or(|before| step < before) {
                    found.insert(file, step);
                }
                if follow && followed.get(&file).is_none_or(|&before| step < before) {
                    followed.insert(file, step);
                    renewed.push((file, step));
                }
            }
        }
        // in the order of the imports of a fresh server (`BuildScheduler::pop_item`)
        let mut found: Vec<(SourceFileKey, BuildSteps)> = found.into_iter().collect();
        found.sort_by_key(|&(file, _)| self.arch_order(file));
        found
    }

    /// Remove the variables, functions and classes of `symbol`, before its arch is walked again.
    pub fn unload_content(session: &mut SessionInfo, symbol: SymbolKey) {
        let Ok(symbol) = FileContentParent::try_from(symbol) else { return };
        match symbol {
            FileContentParent::File(f) => {
                let file = &mut session.st_mut()[f];
                file.future_annotations = false;
                file.annotation_ranges.clear();
                file.type_checking_ranges.clear();
                file.lazy_type_ranges.clear();
                file.typing_aliases = Default::default();
                file.runtime_declared_names.clear();
            },
            FileContentParent::PythonPackage(p) => {
                let package = &mut session.st_mut()[p];
                package.future_annotations = false;
                package.annotation_ranges.clear();
                package.type_checking_ranges.clear();
                package.lazy_type_ranges.clear();
                package.typing_aliases = Default::default();
                package.runtime_declared_names.clear();
            },
            FileContentParent::Module(m) => {
                let module = &mut session.st_mut()[m];
                module.future_annotations = false;
                module.annotation_ranges.clear();
                module.type_checking_ranges.clear();
                module.lazy_type_ranges.clear();
                module.typing_aliases = Default::default();
                module.runtime_declared_names.clear();
            },
            FileContentParent::Class(_) => {},
            FileContentParent::Function(f) => {
                session.st_mut()[f].typing_scope = None;
            },
        }
        MemberCache::clear(session);
        if !matches!(SymbolKey::from(symbol), SymbolKey::Function(_) | SymbolKey::Class(_)) {
            session.st_mut().hand_over_ext_symbols(symbol);
        }
        for child in symbol.children(session.st()).collect::<Vec<_>>() {
            Self::unload_recursively(session, child);
            session.st_mut().remove(child);
        }
        symbol.symbols_mut(session.st_mut()).clear();
        symbol.reset_sections(session.st_mut());
    }

    fn unload_recursively(session: &mut SessionInfo, symbol: SymbolKey) {
        for child in session.st().children(symbol) {
            Self::unload_recursively(session, child);
        }
        SyncOdoo::on_unload(session, symbol);
    }

    /// Drops `root` and its whole subtree if it's still present. Only callable from
    /// `EntryPointMgr::remove_entry` (gated by `EntryPointToken`), for entry points that own their root (i.e. not
    /// `EntryPointType::ADDON`, which shares the main entry's root).
    pub(crate) fn drop_root_if_present(&mut self, root: RootKey, _: EntryPointToken) {
        if self.roots.contains_key(root) {
            self.remove(root.into());
        }
    }

    // ===== Symbol removal helpers ======

    /// Remove symbol and descendants from the symbol table.
    fn remove(&mut self, key: SymbolKey) {
        self.drop_member_index();
        for child in self.children(key) {
            self.remove(child);
        }
        for ext_var in self.ext_symbols.remove(key) {
            self.remove(ext_var.into());
        }
        if let Some(file) = key.as_source_file_key() {
            self.runtime_fields.remove(file);
        }
        match key {
            SymbolKey::Root(k) => { self.roots.remove(k); }
            SymbolKey::DiskDir(k) => { self.disk_dirs.remove(k); }
            SymbolKey::Namespace(k) => { self.namespaces.remove(k); }
            SymbolKey::PythonPackage(k) => { self.python_packages.remove(k); }
            SymbolKey::Module(k) => { self.modules.remove(k); }
            SymbolKey::File(k) => { self.files.remove(k); }
            SymbolKey::Compiled(k) => { self.compiled.remove(k); }
            SymbolKey::Class(k) => { self.classes.remove(k); }
            SymbolKey::Function(k) => { self.functions.remove(k); }
            SymbolKey::Variable(k) => { self.variables.remove(k); }
            SymbolKey::XmlFile(k) => { self.xml_files.remove(k); }
            SymbolKey::XmlRecord(k) => { self.xml_records.remove(k); }
            SymbolKey::XmlField(k) => { self.xml_fields.remove(k); }
            SymbolKey::XmlAsset(k) => { self.xml_assets.remove(k); }
            SymbolKey::XmlMenuItem(k) => { self.xml_menuitems.remove(k); }
            SymbolKey::XmlTemplate(k) => { self.xml_templates.remove(k); }
            SymbolKey::XmlDelete(k) => { self.xml_deletes.remove(k); }
            SymbolKey::CsvFile(k) => { self.csv_files.remove(k); }
            SymbolKey::JsFile(k) => { self.js_files.remove(k); }
        }
    }

    fn children(&self, key:SymbolKey) -> Vec<SymbolKey> {
        let mut result = vec![];
        if let Ok(parent) =  <FileContentParent>::try_from(key){
            result.extend(parent.children(self));
        }
        if let Ok(parent) = <FileSystemSymbolParent>::try_from(key){
            result.extend(parent.children(self));
        }
        // Data file parent: Module only
        if let SymbolKey::Module(module_key) = key {
            result.extend(self[module_key].data_file_symbols().values().copied().map(SymbolKey::from));
        }
        if let Ok(parent) = <JsFileParent>::try_from(key){
            result.extend(parent.js_symbols(self).values().copied().map(SymbolKey::from));
        }
        if let Ok(parent) = <XmlDataParent>::try_from(key){
            result.extend(parent.data_symbols(self).iter().copied().map(SymbolKey::from));
        }
        if let Ok(parent) = <XmlFieldParent>::try_from(key) {
            result.extend(parent.fields(self).values().copied().map(SymbolKey::from));
        }
        result
    }

    fn unlink_from_parent(&mut self, child: FileSystemSymbolKey) {
        match child {
            FileSystemSymbolKey::File(f) => {
                let file_symbol = &self[f];
                let name = file_symbol.name.to_string();
                let parent = file_symbol.parent();
                self.remove_from_parent_fs_symbols(parent, &name);
            },
            FileSystemSymbolKey::Module(m) => {
                let module_symbol = &self[m];
                let name = module_symbol.name.to_string();
                let parent = module_symbol.parent();
                self.remove_from_parent_fs_symbols(parent.into(), &name);
            },
            FileSystemSymbolKey::PythonPackage(p) => {
                let package_symbol = &self[p];
                let name = package_symbol.name.to_string();
                let parent = package_symbol.parent();
                self.remove_from_parent_fs_symbols(parent, &name);
            },
            FileSystemSymbolKey::Namespace(n) => {
                let namespace_symbol = &self[n];
                let name = namespace_symbol.name.clone();
                let parent = namespace_symbol.parent();
                self.remove_from_parent_fs_symbols(parent, &name);
            },
            FileSystemSymbolKey::DiskDir(d) => {
                let disk_dir_symbol = &self[d];
                let name = disk_dir_symbol.name.clone();
                let parent = disk_dir_symbol.parent();
                self.remove_from_parent_fs_symbols(parent, &name);
            },
            FileSystemSymbolKey::Compiled(c) => {
                let compiled_symbol = &self[c];
                let name = compiled_symbol.name.clone();
                let parent = compiled_symbol.parent();
                self.remove_from_parent_fs_symbols(parent, &name);
            },
            FileSystemSymbolKey::XmlFile(x) => {
                let xml_symbol = &self[x];
                let parent = xml_symbol.parent();
                let path = xml_symbol.path.clone();
                self.remove_from_module_data_symbols(parent, &path);
            },
            FileSystemSymbolKey::CsvFile(c) => {
                let csv_symbol = &self[c];
                let parent = csv_symbol.parent();
                let path = csv_symbol.path.clone();
                self.remove_from_module_data_symbols(parent, &path);
            },
            FileSystemSymbolKey::JsFile(j) => {
                let js_symbol = &self[j];
                let parent = js_symbol.parent();
                let path = js_symbol.path.clone();
                self.remove_from_parent_js_symbols(parent, &path);
            },

        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::entry_point::EntryPointMgr;
    use crate::core::symbols::symbol_keys::KeyValidator;
    use crate::oyarn;

    fn range_at(start: u32) -> TextRange {
        TextRange::new(TextSize::new(start), TextSize::new(start + 1))
    }

    /// Parent-linking half of `add_new_module_package`. The other half,
    /// `load_manifest_content`, needs a `SessionInfo` and reads the manifest from disk.
    fn add_module(st: &mut SymbolTable, parent: NamespaceKey, name: &str, path: &str) -> Result<ModuleKey, NameTakenError> {
        st.check_fs_symbol_name_vacant(parent.into(), name)?;
        let is_external = st.is_external(parent.into());
        let module = ModuleSymbol::new(name, Path::new(path), parent, is_external);
        let module_key = st.modules.insert(module);
        st.add_to_parent_fs_symbols(parent.into(), module_key.into(), name, path);
        Ok(module_key)
    }

    /// One symbol of every kind used as a parent below. `NamespaceSymbol` files its children by
    /// path, so everything given `namespace` as parent must live under `/root/ns`.
    struct Fixture {
        st: SymbolTable,
        ep_mgr: EntryPointMgr,
        root: RootKey,
        namespace: NamespaceKey,
        disk_dir: DiskDirKey,
        module: ModuleKey,
    }

    impl Fixture {
        fn new() -> Self {
            let mut st = SymbolTable::new();
            let mut ep_mgr = EntryPointMgr::new();
            let entry_key = ep_mgr.create_main_entry_for_test(&mut st, "/root");
            let root = ep_mgr[entry_key].root();
            let namespace = st.add_new_namespace(root.into(), "ns", "/root/ns").unwrap();
            let disk_dir = st.add_new_disk_dir(root.into(), "dd", "/root/dd").unwrap();
            let module = add_module(&mut st, namespace, "mod", "/root/ns/mod").unwrap();
            Self { st, ep_mgr, root, namespace, disk_dir, module }
        }

        fn holds(&mut self, parent: SymbolKey, child: impl Into<SymbolKey>) -> bool {
            self.st.children(parent).contains(&child.into())
        }
    }

    #[test]
    fn source_files_round_trip_through_their_parent() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        // One child per `SourceFileKey` variant. `File` and `JsFile` appear twice, to cover both
        // of their parent kinds; the namespace is the only hand-written `FileSystemItemHolder`.
        let in_root = f.st.add_new_file(f.root.into(), "in_root", "/root/in_root.py")?;
        let in_namespace = f.st.add_new_file(f.namespace.into(), "in_namespace", "/root/ns/in_namespace.py")?;
        let package = f.st.add_new_python_package(f.root.into(), "a_package", "/root/a_package", "")?;
        let module = add_module(&mut f.st, f.namespace, "another_module", "/root/ns/another_module")?;
        let xml_file = f.st.add_new_xml_file(f.module, "data.xml", "/root/ns/mod/data.xml")?;
        let csv_file = f.st.add_new_csv_file(f.module, "res.partner.csv", "/root/ns/mod/res.partner.csv")?;
        let js_in_module = f.st.add_new_js_file(&mut f.ep_mgr, JsFileParent::Module(f.module), "widget.js", "/root/ns/mod/static/src/widget.js")?;
        let js_in_disk_dir = f.st.add_new_js_file(&mut f.ep_mgr, JsFileParent::DiskDir(f.disk_dir), "lib.js", "/root/dd/lib.js")?;
        let sibling = f.st.add_new_file(f.module.into(), "sibling", "/root/ns/mod/sibling.py")?;

        let cases: Vec<(SymbolKey, SourceFileKey)> = vec![
            (f.root.into(), in_root.into()),
            (f.namespace.into(), in_namespace.into()),
            (f.root.into(), package.into()),
            (f.namespace.into(), module.into()),
            (f.module.into(), xml_file.into()),
            (f.module.into(), csv_file.into()),
            (f.module.into(), js_in_module.into()),
            (f.disk_dir.into(), js_in_disk_dir.into()),
        ];

        for (parent, child) in cases {
            assert!(f.holds(parent, child), "{child:?} is not a child of {parent:?}");
            assert_eq!(f.st.parent(child), Some(parent), "{child:?} does not point back at {parent:?}");

            f.st.unlink_from_parent(child.into());
            assert!(!f.holds(parent, child), "{child:?} is still a child of {parent:?} after unlink");
        }

        assert!(f.holds(f.module.into(), sibling), "an unlink evicted an unrelated sibling");
        Ok(())
    }

    #[test]
    fn file_content_round_trips_and_dies_with_its_file() {
        let mut f = Fixture::new();
        let file = f.st.add_new_file(f.module.into(), "models", "/root/ns/mod/models.py").unwrap();
        let class = f.st.add_new_class(file.into(), "AClass", range_at(0), TextSize::new(0));
        let method = f.st.add_new_function(class.into(), "method", range_at(10), TextSize::new(10));
        let local = f.st.add_new_variable(method, "local", range_at(20));

        assert!(f.holds(file.into(), class));
        assert!(f.holds(class.into(), method));
        assert!(f.holds(method.into(), local));
        assert_eq!(f.st.parent(local), Some(SymbolKey::from(method)));

        // what `unload` does, minus `SyncOdoo::on_unload`
        f.st.unlink_from_parent(file.into());
        f.st.remove(file.into());

        assert!(!f.holds(f.module.into(), file));
        for key in [SymbolKey::from(file), class.into(), method.into(), local.into()] {
            assert!(!f.st.is_key_valid(key), "{key:?} outlived its file");
        }
        assert!(f.st.is_key_valid(f.module), "removing a file took its module down");
        f.st.assert_no_orphans();
    }

    #[test]
    fn xml_data_round_trips_and_dies_with_its_file() {
        let mut f = Fixture::new();
        let xml_file = f.st.add_new_xml_file(f.module, "data.xml", "/root/ns/mod/data.xml").unwrap();
        let csv_file = f.st.add_new_csv_file(f.module, "res.partner.csv", "/root/ns/mod/res.partner.csv").unwrap();

        let record = f.st.add_new_xml_record(XmlDataParent::XmlFile(xml_file), (oyarn!("res.partner"), 0..1), Some(oyarn!("a_partner")), range_at(0));
        let menuitem = f.st.add_new_xml_menuitem(xml_file, Some(oyarn!("a_menu")), range_at(10));
        let field = f.st.add_new_xml_field(XmlFieldParent::XmlRecord(record), "name", range_at(1), None, None, None).unwrap();
        let csv_record = f.st.add_new_xml_record(XmlDataParent::CsvFile(csv_file), (oyarn!("res.partner"), 0..1), Some(oyarn!("a_csv_partner")), range_at(0));

        assert!(f.holds(xml_file.into(), record));
        assert!(f.holds(xml_file.into(), menuitem));
        assert!(f.holds(record.into(), field));
        assert!(f.holds(csv_file.into(), csv_record));
        assert_eq!(f.st.parent(field), Some(SymbolKey::from(record)));

        f.st.unlink_from_parent(xml_file.into());
        f.st.remove(xml_file.into());

        assert!(!f.holds(f.module.into(), xml_file));
        for key in [SymbolKey::from(record), menuitem.into(), field.into()] {
            assert!(!f.st.is_key_valid(key), "{key:?} outlived its xml file");
        }
        assert!(f.st.is_key_valid(csv_record), "removing the xml file took the csv records down");
        f.st.assert_no_orphans();
    }

    /// A removed symbol drops the index of members: it holds symbols (a file built again from its start gets new
    /// ones). A symbol added by a build does not.
    #[test]
    fn removing_a_symbol_drops_the_member_index() -> Result<(), NameTakenError> {
        use crate::features::references::{MemberFileIndex, MemberIndexKey};
        let mut f = Fixture::new();
        let file = f.st.add_new_file(f.module.into(), "models", "/root/ns/mod/models.py")?;
        let key = MemberIndexKey { name: oyarn!("x"), filtered: false };
        let made = std::sync::Arc::new(MemberFileIndex { hits: vec![], strings: vec![], built: f.st.member_index_drops });
        assert!(f.st.keep_member_index(&key, file.into(), made));
        let variable = f.st.add_new_variable(file, "x", range_at(0));
        assert!(f.st.member_index_of(&key, file.into()).is_some());
        f.st.remove(variable.into());
        assert!(f.st.member_index_of(&key, file.into()).is_none());
        Ok(())
    }

    /// Every family at once, plus the ext symbols hanging off the module's files — the one
    /// child-like relation `children()` does not cover. Removing the module has to leave
    /// nothing behind.
    #[test]
    fn unloading_a_module_leaves_no_orphan() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        let file = f.st.add_new_file(f.module.into(), "models", "/root/ns/mod/models.py")?;
        let class = f.st.add_new_class(file.into(), "AClass", range_at(0), TextSize::new(0));
        let method = f.st.add_new_function(class.into(), "method", range_at(10), TextSize::new(10));
        f.st.add_new_variable(method, "local", range_at(20));
        f.st.add_new_variable(f.module, "MODULE_CONSTANT", range_at(0));

        let xml_file = f.st.add_new_xml_file(f.module, "data.xml", "/root/ns/mod/data.xml")?;
        let record = f.st.add_new_xml_record(XmlDataParent::XmlFile(xml_file), (oyarn!("res.partner"), 0..1), None, range_at(0));
        _ = f.st.add_new_xml_field(XmlFieldParent::XmlRecord(record), "name", range_at(1), None, None, None);
        let csv_file = f.st.add_new_csv_file(f.module, "res.partner.csv", "/root/ns/mod/res.partner.csv")?;
        f.st.add_new_xml_record(XmlDataParent::CsvFile(csv_file), (oyarn!("res.partner"), 0..1), None, range_at(0));
        _ = f.st.add_new_js_file(&mut f.ep_mgr, JsFileParent::Module(f.module), "widget.js", "/root/ns/mod/static/src/widget.js");

        // injected into a file outside the module, but owned by one of its files: it dies with
        // the owner, through `ext_symbols` rather than through any holder.
        let host = f.st.add_new_file(f.root.into(), "host", "/root/host.py")?;
        let injected = f.st.add_new_ext_symbol(host.into(), "injected", range_at(30), file.into());

        f.st.assert_no_orphans();

        f.st.unlink_from_parent(f.module.into());
        f.st.remove(f.module.into());

        assert!(!f.st.is_key_valid(f.module), "the module survived its own removal");
        assert!(!f.st.is_key_valid(injected), "the ext symbol outlived its owner");
        assert!(f.st.is_key_valid(host), "removing the module took the injection target down");
        f.st.assert_no_orphans();
        Ok(())
    }

    /// Ext symbols injected by an ARCH_EVAL are not found any more when the owner is evaluated again, but
    /// the ones injected by another owner into the same target are. One injected again at the same place
    /// keeps its key; one that is not is removed by the next re-evaluation.
    #[test]
    fn eval_ext_symbols_are_retired_on_reevaluation() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        let file = f.st.add_new_file(f.module.into(), "models", "/root/ns/mod/models.py")?;
        let other_file = f.st.add_new_file(f.module.into(), "other", "/root/ns/mod/other.py")?;
        let class = f.st.add_new_class(file.into(), "AClass", range_at(0), TextSize::new(0));
        let from_file = f.st.add_new_ext_symbol(class.into(), "from_file", range_at(10), file.into());
        let from_other = f.st.add_new_ext_symbol(class.into(), "from_other", range_at(20), other_file.into());
        assert_eq!(f.st.get_ext_symbol(class.into(), "from_file"), vec![from_file]);

        let dropped = f.st.add_new_ext_symbol(class.into(), "dropped", range_at(30), file.into());

        f.st.retire_ext_symbols(file.into());

        assert!(f.st.get_ext_symbol(class.into(), "from_file").is_empty());
        assert!(f.st.get_ext_symbol(class.into(), "dropped").is_empty());
        assert_eq!(f.st.get_ext_symbol(class.into(), "from_other"), vec![from_other]);
        assert!(f.st.is_key_valid(from_file), "what references the symbol lost it before the re-evaluation");

        // the same name at another place is another symbol, at the same place it is the same one
        let moved = f.st.add_new_ext_symbol(class.into(), "from_file", range_at(40), file.into());
        let again = f.st.add_new_ext_symbol(class.into(), "from_file", range_at(10), file.into());
        assert_ne!(moved, from_file);
        assert_eq!(again, from_file, "the symbol injected again changed its key");
        assert_eq!(f.st.ext_symbol_target(again), Some(class.into()));

        f.st.retire_ext_symbols(file.into());
        assert!(!f.st.is_key_valid(dropped), "a symbol that is not injected again survived two re-evaluations");
        assert!(f.st.is_key_valid(from_file));

        f.st.unlink_from_parent(f.module.into());
        f.st.remove(f.module.into());
        assert!(!f.st.is_key_valid(from_file), "a retired ext symbol outlived its owner");
        assert!(!f.st.is_key_valid(moved));
        f.st.assert_no_orphans();
        Ok(())
    }

    /// Ext symbols of one name, injected into a class by functions of one file, each at its own place. The
    /// functions are created from the first to the last place, or from the last to the first.
    fn ext_symbols_injected_by_functions(reverse: bool) -> Result<Vec<TextSize>, NameTakenError> {
        let mut f = Fixture::new();
        let file = f.st.add_new_file(f.module.into(), "models", "/root/ns/mod/models.py")?;
        let class = f.st.add_new_class(file.into(), "AClass", range_at(0), TextSize::new(0));
        let mut places: Vec<u32> = (1..=8).map(|i| i * 100).collect();
        if reverse {
            places.reverse();
        }
        for place in places {
            let function = f.st.add_new_function(file.into(), &format!("inject_{place}"), range_at(place), TextSize::new(place));
            f.st.add_new_ext_symbol(class.into(), "x", range_at(place + 10), function.into());
        }
        let found = f.st.get_ext_symbol(class.into(), "x");
        let all = f.st.get_all_ext_symbols(class.into(), "").remove("x").unwrap_or_default();
        assert_eq!(found, all, "get_all_ext_symbols and get_ext_symbol disagree on the order");
        Ok(found.into_iter().map(|variable| f.st[variable].range.start()).collect())
    }

    /// The ext symbols of a name come in the order of their place in the file, whatever the order in which their
    /// owners were created (and so their keys).
    #[test]
    fn ext_symbols_come_in_source_order_whatever_the_creation_order() -> Result<(), NameTakenError> {
        let expected: Vec<TextSize> = (1..=8).map(|i| TextSize::new(i * 100 + 10)).collect();
        assert_eq!(ext_symbols_injected_by_functions(false)?, expected);
        assert_eq!(ext_symbols_injected_by_functions(true)?, expected);
        Ok(())
    }

    /// One owner injects a name at places of several sections: they come in the order of their place.
    #[test]
    fn ext_symbols_of_one_owner_come_in_source_order_across_sections() -> Result<(), NameTakenError> {
        use crate::core::symbols::storage::symbol_mgr::SymbolMgr;
        let mut f = Fixture::new();
        let file = f.st.add_new_file(f.module.into(), "models", "/root/ns/mod/models.py")?;
        let class = f.st.add_new_class(file.into(), "AClass", range_at(0), TextSize::new(0));
        for i in 1..=8 {
            f.st[file].add_section(TextSize::new(i * 100), None);
        }
        // from the last section to the first
        for i in (1..=8).rev() {
            f.st.add_new_ext_symbol(class.into(), "x", range_at(i * 100 + 10), file.into());
        }
        let starts: Vec<TextSize> = f.st.get_ext_symbol(class.into(), "x").into_iter().map(|variable| f.st[variable].range.start()).collect();
        let expected: Vec<TextSize> = (1..=8).map(|i| TextSize::new(i * 100 + 10)).collect();
        assert_eq!(starts, expected);
        Ok(())
    }

    /// Ext symbols injected by several files come in the order of the paths of the files, whatever the order in
    /// which the files were created.
    #[test]
    fn ext_symbols_of_several_files_come_in_path_order() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        let host = f.st.add_new_file(f.module.into(), "host", "/root/ns/mod/host.py")?;
        let class = f.st.add_new_class(host.into(), "AClass", range_at(0), TextSize::new(0));
        let mut expected = vec![];
        for letter in ('a'..='h').rev() {
            let file = f.st.add_new_file(f.module.into(), &letter.to_string(), &format!("/root/ns/mod/{letter}.py"))?;
            expected.push(f.st.add_new_ext_symbol(class.into(), "x", range_at(10), file.into()));
        }
        expected.reverse();
        assert_eq!(f.st.get_ext_symbol(class.into(), "x"), expected);
        assert_eq!(f.st.get_all_ext_symbols(class.into(), "").remove("x").unwrap_or_default(), expected);
        Ok(())
    }

    /// A file opened out of the workspace is built again under the entry of each file that imports it. Both File
    /// symbols have the same path and inject the same name at the same place: lookups give one variable, the one
    /// of the non-external file, and the copy's once that file is gone.
    #[test]
    fn ext_symbols_of_copies_of_one_file_give_one_variable() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        let target = f.st.add_new_file(f.module.into(), "json", "/root/ns/mod/json.py")?;
        // the copy is created first, so its key does not decide which one is kept
        let copy = f.st.add_new_file(f.disk_dir.into(), "level", "/root/ns/mod/level.py")?;
        f.st[copy].is_external = true;
        let own = f.st.add_new_file(f.module.into(), "level", "/root/ns/mod/level.py")?;
        f.st[own].is_external = false;
        let from_copy = f.st.add_new_ext_symbol(target.into(), "custom", range_at(10), copy.into());
        let from_own = f.st.add_new_ext_symbol(target.into(), "custom", range_at(10), own.into());
        assert_ne!(from_copy, from_own);

        assert_eq!(f.st.get_ext_symbol(target.into(), "custom"), vec![from_own]);
        assert_eq!(f.st.get_all_ext_symbols(target.into(), "").remove("custom").unwrap_or_default(), vec![from_own]);

        f.st.unlink_from_parent(own.into());
        f.st.remove(own.into());
        assert_eq!(f.st.get_ext_symbol(target.into(), "custom"), vec![from_copy]);
        assert_eq!(f.st.get_all_ext_symbols(target.into(), "").remove("custom").unwrap_or_default(), vec![from_copy]);
        f.st.assert_no_orphans();
        Ok(())
    }

    /// Only variables at the same place of the same path are merged: the same name injected at two places of one
    /// file, or at the same place of two files, gives two variables.
    #[test]
    fn ext_symbols_at_different_places_stay_apart() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        let target = f.st.add_new_file(f.module.into(), "json", "/root/ns/mod/json.py")?;
        let first = f.st.add_new_file(f.module.into(), "first", "/root/ns/mod/first.py")?;
        let second = f.st.add_new_file(f.module.into(), "second", "/root/ns/mod/second.py")?;
        let a = f.st.add_new_ext_symbol(target.into(), "custom", range_at(10), first.into());
        let b = f.st.add_new_ext_symbol(target.into(), "custom", range_at(40), first.into());
        let c = f.st.add_new_ext_symbol(target.into(), "custom", range_at(10), second.into());
        assert_eq!(f.st.get_ext_symbol(target.into(), "custom"), vec![a, b, c]);
        assert_eq!(f.st.get_all_ext_symbols(target.into(), "").remove("custom").unwrap_or_default(), vec![a, b, c]);
        Ok(())
    }

    /// `ModuleSymbol` implements four holder traits, which is why `children` is a sequence of
    /// `if let`s over the parent enums instead of a match.
    #[test]
    fn module_children_join_every_family_it_holds() {
        let mut f = Fixture::new();
        let file = f.st.add_new_file(f.module.into(), "models", "/root/ns/mod/models.py").unwrap();
        let constant = f.st.add_new_variable(f.module, "MODULE_CONSTANT", range_at(0));
        let xml_file = f.st.add_new_xml_file(f.module, "data.xml", "/root/ns/mod/data.xml").unwrap();
        let csv_file = f.st.add_new_csv_file(f.module, "res.partner.csv", "/root/ns/mod/res.partner.csv").unwrap();
        let js_file = f.st.add_new_js_file(&mut f.ep_mgr, JsFileParent::Module(f.module), "widget.js", "/root/ns/mod/static/src/widget.js").unwrap();

        let children = f.st.children(f.module.into());
        for expected in [SymbolKey::from(file), constant.into(), xml_file.into(), csv_file.into(), js_file.into()] {
            assert!(children.contains(&expected), "{expected:?} missing from the module's children");
            assert_eq!(f.st.parent(expected), Some(SymbolKey::from(f.module)));
        }
        assert_eq!(children.len(), 5, "the module reports children it was not given: {children:?}");
    }

    type AddNewFn = fn(&mut SymbolTable, RootKey, &str, &str) -> Result<SymbolKey, NameTakenError>;

    #[test]
    fn fs_symbols_collide_on_name_not_path() -> Result<(), NameTakenError> {
        let add_new_funcs: Vec<(&str, AddNewFn)> = vec![
            ("file", |st, p, name, path| Ok(st.add_new_file(p.into(), name, path)?.into())),
            ("python_package", |st, p, name, path| Ok(st.add_new_python_package(p.into(), name, path, "")?.into())),
            ("namespace", |st, p, name, path| Ok(st.add_new_namespace(p.into(), name, path)?.into())),
            ("disk_dir", |st, p, name, path| Ok(st.add_new_disk_dir(p.into(), name, path)?.into())),
            ("compiled", |st, p, name, path| Ok(st.add_new_compiled(p.into(), name, path)?.into())),
        ];

        for (kind, add_new_fn) in add_new_funcs {
            let mut f = Fixture::new();
            let first = add_new_fn(&mut f.st, f.root, "dup", "/root/dup_a")?;
            let children_before = f.st.children(f.root.into()).len();

            let err = add_new_fn(&mut f.st, f.root, "dup", "/root/dup_b").unwrap_err();
            assert_eq!(err.0, first, "{kind}: the error does not name the symbol already there");
            assert_eq!(f.st.children(f.root.into()).len(), children_before, "{kind}: the rejected insert left a child behind");

            let same_path = add_new_fn(&mut f.st, f.root, "other", "/root/dup_a")?;
            assert!(f.holds(f.root.into(), same_path), "{kind}: a second name on one path was rejected");
            f.st.assert_no_orphans();
        }
        Ok(())
    }

    #[test]
    fn a_name_is_taken_whatever_kind_took_it() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        let file = f.st.add_new_file(f.root.into(), "shared", "/root/shared.py")?;
        let err = f.st.add_new_namespace(f.root.into(), "shared", "/root/shared").unwrap_err();
        assert_eq!(err.0, SymbolKey::from(file));

        let module = add_module(&mut f.st, f.namespace, "dup", "/root/ns/dup")?;
        let err = add_module(&mut f.st, f.namespace, "dup", "/root/ns/dup_bis").unwrap_err();
        assert_eq!(err.0, SymbolKey::from(module));
        add_module(&mut f.st, f.namespace, "other", "/root/ns/dup")?;
        f.st.assert_no_orphans();
        Ok(())
    }

    #[test]
    fn data_files_collide_on_path_not_name() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        let xml_file = f.st.add_new_xml_file(f.module, "data.xml", "/root/ns/mod/data.xml")?;

        let err = f.st.add_new_xml_file(f.module, "other.xml", "/root/ns/mod/data.xml").unwrap_err();
        assert_eq!(err.0, SymbolKey::from(xml_file));
        let err = f.st.add_new_csv_file(f.module, "data.csv", "/root/ns/mod/data.xml").unwrap_err();
        assert_eq!(err.0, SymbolKey::from(xml_file), "xml and csv files share one map");

        f.st.add_new_xml_file(f.module, "data.xml", "/root/ns/mod/sub/data.xml")?;
        assert_eq!(f.st[f.module].data_file_symbols.len(), 2, "a second path under one name was rejected");
        f.st.assert_no_orphans();
        Ok(())
    }

    #[test]
    fn js_files_collide_on_path_not_name() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        for (parent, dir) in [
            (JsFileParent::Module(f.module), "/root/ns/mod/static/src"),
            (JsFileParent::DiskDir(f.disk_dir), "/root/dd"),
        ] {
            let first = f.st.add_new_js_file(&mut f.ep_mgr, parent, "widget.js", &format!("{dir}/widget.js"))?;

            let err = f.st.add_new_js_file(&mut f.ep_mgr, parent, "other.js", &format!("{dir}/widget.js")).unwrap_err();
            assert_eq!(err.0, SymbolKey::from(first), "{parent:?}: the error does not name the file already there");

            f.st.add_new_js_file(&mut f.ep_mgr, parent, "widget.js", &format!("{dir}/sub/widget.js"))?;
            assert_eq!(parent.js_symbols(&f.st).len(), 2, "{parent:?}: a second path under one name was rejected");
        }

        f.st.add_new_js_file(&mut f.ep_mgr, JsFileParent::DiskDir(f.disk_dir), "shared.js", "/root/shared.js")?;
        f.st.add_new_js_file(&mut f.ep_mgr, JsFileParent::Module(f.module), "shared.js", "/root/shared.js")?;
        f.st.assert_no_orphans();
        Ok(())
    }

    #[test]
    fn xml_fields_collide_on_name() -> Result<(), NameTakenError> {
        let mut f = Fixture::new();
        let xml_file = f.st.add_new_xml_file(f.module, "data.xml", "/root/ns/mod/data.xml")?;
        let record = f.st.add_new_xml_record(XmlDataParent::XmlFile(xml_file), (oyarn!("res.partner"), 0..1), Some(oyarn!("a_partner")), range_at(0));
        let asset = f.st.add_new_xml_asset(xml_file, Some(oyarn!("an_asset")), range_at(10));

        for parent in [XmlFieldParent::XmlRecord(record), XmlFieldParent::XmlAsset(asset)] {
            let first = f.st.add_new_xml_field(parent, "name", range_at(1), None, None, None)?;

            let err = f.st.add_new_xml_field(parent, "name", range_at(2), None, None, None).unwrap_err();
            assert_eq!(err.0, SymbolKey::from(first), "{parent:?}: the error does not name the field already there");

            f.st.add_new_xml_field(parent, "other", range_at(3), None, None, None)?;
            assert_eq!(parent.fields(&f.st).len(), 2, "{parent:?}: a second field name was rejected");
        }
        f.st.assert_no_orphans();
        Ok(())
    }
}
