use itertools::Itertools;
use slotmap::SlotMap;
use slotmap::new_key_type;
use crate::constants::{BuildSteps, DiagnosticSource};
use crate::utils::HashMap;
use crate::utils::HashSet;
use std::collections::VecDeque;

use crate::constants::OYarn;
use crate::core::symbols::symbol_table_impl::MemberCache;
use crate::core::symbols::storage::xml::xml_field_symbol::XmlFieldName;
use crate::core::symbols::symbol_mgr::iter_symbol_keys;
use crate::core::symbols::symbol_keys::ModelSymbolKey;
use crate::core::symbols::symbol_keys::SourceFileKey;
use crate::core::symbols::symbol_keys::SymbolKey;
use crate::core::symbols::symbol_keys::XmlRecordKey;
use crate::core::symbols::symbol_keys::{ClassKey, ClassWithModule, ModuleKey};
use crate::core::symbols::storage::SymbolTable;
use crate::oyarn;
use crate::threads::SessionInfo;
use crate::tree::OYarnExt;
use crate::weak_collections::{WeakMap, WeakSet};

use super::symbols::ModuleSymbol;
new_key_type! {
    pub struct ModelKey;
}

#[derive(Debug, Clone)]
pub struct ModelMgr {
    models_index: HashMap<OYarn, ModelKey>,
    models_arena: SlotMap<ModelKey, Model>,
}

impl Default for ModelMgr {
    fn default() -> Self {
        Self {
            models_index: HashMap::default(),
            models_arena: SlotMap::with_key(),
        }
    }
}

impl ModelMgr {
    pub fn new() -> Self {
        Self::default()
    }

    // Adds a new model, if it already exists, returns the existing one
    pub fn add_or_get_model(&mut self, model_name: &OYarn) -> ModelKey {
        if let Some(&key) = self.models_index.get(model_name) {
            return key;
        }
        let model = Model::new(model_name.clone());
        let key = self.models_arena.insert(model);
        self.models_index.insert(model_name.clone(), key);
        key
    }

    /// Drops every `Model`
    pub fn clear_models(&mut self) {
        self.models_arena.clear();
        self.models_index.clear();
    }

    pub fn iter_models(&self) -> impl Iterator<Item = (&OYarn, &ModelKey)> {
        self.models_index.iter()
    }

    /// The model that the XML id of an `ir.model` record is of (`model_res_partner`, `base.model_res_partner`).
    pub fn model_of_xml_id(&self, xml_id: &str) -> Option<OYarn> {
        let table = xml_id.rsplit('.').next()?.strip_prefix("model_")?;
        let dotless = |c: char| if c == '.' { '_' } else { c };
        self.models_index
            .keys()
            .find(|model| model.chars().map(dotless).eq(table.chars()))
            .cloned()
    }

    pub fn get_model_key(&self, name: &str) -> Option<ModelKey> {
        self.models_index.get(name).copied()
    }

    pub fn get_model(&self, name: &str) -> Option<&Model> {
        self.models_index.get(name).map(|key| &self[*key])
    }

}

impl std::ops::Index<ModelKey> for ModelMgr {
    type Output = Model;
    // This is *only* safe for two reasons:
    // 1. Models are never removed
    // 2. We call it usually after `get_model_key`
    // Any of these changing will make this indexing potentially unsafe
    fn index(&self, k: ModelKey) -> &Model {
        &self.models_arena[k]
    }
}

impl std::ops::IndexMut<ModelKey> for ModelMgr {
    fn index_mut(&mut self, k: ModelKey) -> &mut Model {
        &mut self.models_arena[k]
    }
}

#[derive(Debug, Clone)]
pub struct ModelData {
    pub name: OYarn,
    pub inherit: Vec<OYarn>,
    pub inherits: Vec<(OYarn, OYarn)>,

    pub description: String,
    pub auto: bool,
    pub log_access: bool,
    pub table: String,
    pub sequence: String,
    pub sql_constraints: Vec<String>,
    pub is_abstract: bool,
    pub transient: bool,
    pub rec_name: Option<String>,
    pub order: String,
    pub check_company_auto: bool,
    pub parent_name: String,
    pub active_name: Option<String>,
    pub parent_store: bool,
    pub data_name: String,
    pub fold_name: String,
    /// Key: compute function name, Value: field names that are computed by this function
    pub computes: HashMap<OYarn, HashSet<OYarn>>,
}

impl Default for ModelData {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelData {
    pub fn new() -> Self {
        Self {
            name: OYarn::from(""),
            inherit: Vec::new(),
            inherits: Vec::new(),
            description: String::new(),
            auto: false,
            log_access: false,
            table: String::new(),
            sequence: String::new(),
            sql_constraints: Vec::new(),
            is_abstract: false,
            transient: false,
            rec_name: None,
            order: String::from("id"),
            check_company_auto: false,
            parent_name: String::from("parent_id"),
            active_name: None,
            parent_store: false,
            data_name: String::from("date"),
            fold_name: String::from("fold"),
            computes: HashMap::default(),
        }
    }
}

/// The names of the members of a model: `None` for all of them.
type MemberName = Option<OYarn>;

/// The file whose code is being evaluated or validated. It is noted in each model it looks a member of up
/// (`SymbolTable::get_member_symbol`), whatever leads to the records: the fields and the methods on the way may be of
/// other files, that do not tell it of a change of the model.
#[derive(Debug, Clone)]
pub struct ModelReader {
    file: SourceFileKey,
    /// What it is noted for already, by the class or the record of the model
    noted: HashSet<(ModelSymbolKey, MemberName)>,
}

impl ModelReader {
    /// Runs `work`, that evaluates or validates the code of `file`. It may build another file in between, that is noted
    /// on its own.
    pub fn read(session: &mut SessionInfo, file: SourceFileKey, work: impl FnOnce(&mut SessionInfo)) {
        let reader = ModelReader { file, noted: HashSet::default() };
        let outer = session.sync_odoo.model_reader.replace(reader);
        work(session);
        session.sync_odoo.model_reader = outer;
    }

    /// The member `name` of `target` is looked up, all of them if there is none.
    pub fn note(session: &mut SessionInfo, target: SymbolKey, name: Option<&str>) {
        let Some(model_symbol) = target.as_model_symbol_key() else { return };
        let Some(reader) = &mut session.sync_odoo.model_reader else { return };
        let name = name.map(|name| oyarn!("{}", name));
        if !reader.noted.insert((model_symbol, name.clone())) {
            return;
        }
        let file = reader.file;
        let Some(model) = Self::model_of(session, model_symbol) else { return };
        let model = &mut session.model_mgr_mut()[model];
        if !model.dependents.contains(&file) {
            model.read_by.entry(file).or_default().insert(name);
        }
    }

    /// The file reports that only a module out of its dependencies gives `name` to `target` (OLS03028).
    pub fn note_out_of_dependencies(session: &mut SessionInfo, target: SymbolKey, name: &str) {
        let Some(model_symbol) = target.as_model_symbol_key() else { return };
        let Some(file) = Self::current_file(session) else { return };
        let Some(model) = Self::model_of(session, model_symbol) else { return };
        session.model_mgr_mut()[model].add_reader_out_of_dependencies(file, name);
    }

    /// The file whose code is being evaluated or validated.
    pub fn current_file(session: &SessionInfo) -> Option<SourceFileKey> {
        session.sync_odoo.model_reader.as_ref().map(|reader| reader.file)
    }

    fn model_of(session: &SessionInfo, model_symbol: ModelSymbolKey) -> Option<ModelKey> {
        match model_symbol {
            ModelSymbolKey::Class(class) => {
                session.st()[class]._model.as_ref().and_then(|data| session.model_mgr().get_model_key(&data.name))
            }
            ModelSymbolKey::XmlRecord(record) => SymbolTable::get_xml_defined_model(session, record),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Model {
    name: OYarn,
    /// The python classes of the model, with what [`ModelClassesWalker`] needs to know about them
    classes: WeakMap<ClassKey, ModelClass>,
    /// The XML records declaring the model
    xml_symbols: WeakSet<XmlRecordKey>,
    xml_field_symbols: WeakSet<XmlRecordKey>,
    /// The files that use the model by its name, not those that use it through a model that inherits it
    pub dependents: WeakSet<SourceFileKey>,
    /// The other files that look a member of the model up, found or not, and which (see [`ModelReader`]): they do it on the
    /// records of a field. Apart from `dependents`, that Find References searches: its answer would grow with what was
    /// evaluated before it.
    read_by: WeakMap<SourceFileKey, HashSet<MemberName>>,
    /// The files whose reports depend on a member that a module out of their dependencies gives (OLS03028), or may give
    /// (a member or a value of a selection that no module has): any module asks them too, or the report would stay
    reported_out_of_dependencies: WeakMap<SourceFileKey, HashSet<MemberName>>,
    /// The models that had a class with this one in its `_inherit` or `_inherits`: the class may be gone or changed since.
    /// Never filled for `base`, that every model has.
    heirs: HashSet<ModelKey>,
}

/// A class of a model, with its module and the models it points to, resolved when the class is added to the model
/// so that browsing the inheritance of a model does not have to look for them again.
#[derive(Debug, Clone)]
struct ModelClass {
    /// The module declaring the class, with its directory name to check the dependencies
    module: Option<(ModuleKey, OYarn)>,
    /// Models of `_inherit`
    inherit: Vec<ModelKey>,
    /// Models of `_inherits`
    inherits: Vec<ModelKey>,
    /// True if the class declares the model instead of extending it (see [`Model::get_main_symbols`])
    is_main: bool,
}

impl ModelClass {
    fn new(session: &mut SessionInfo, class_key: ClassKey) -> Self {
        let st = session.st();
        let module = st.find_module(class_key).map(|module| (module, st[module].dir_name.clone()));
        let (inherit, inherits, is_main) = match &st[class_key]._model {
            Some(model_data) => (
                model_data.inherit.clone(),
                model_data.inherits.iter().map(|(model_name, _field)| model_name.clone()).collect::<Vec<_>>(),
                !model_data.inherit.contains(&model_data.name),
            ),
            None => (vec![], vec![], false),
        };
        // models are never removed, so the keys stay valid, even for a model that has no class yet
        let model_mgr = session.model_mgr_mut();
        Self {
            module,
            inherit: inherit.iter().map(|model_name| model_mgr.add_or_get_model(model_name)).collect(),
            inherits: inherits.iter().map(|model_name| model_mgr.add_or_get_model(model_name)).collect(),
            is_main,
        }
    }

    /// Whether the class gives its model the members of `model_key`
    fn takes_from(&self, model_key: ModelKey) -> bool {
        self.inherit.contains(&model_key) || self.inherits.contains(&model_key)
    }

    fn is_visible_from(&self, symbol_table: &SymbolTable, from_module: Option<ModuleKey>) -> bool {
        match (from_module, &self.module) {
            (None, _) => true,
            (Some(from_module), Some((module, module_name))) => {
                *module == from_module || ModuleSymbol::is_in_deps(symbol_table, from_module, module_name)
            },
            (Some(_), None) => false,
        }
    }
}

impl Model {
    pub fn new(name: OYarn) -> Self {
        Self {
            name,
            classes: WeakMap::new(),
            xml_symbols: WeakSet::new(),
            xml_field_symbols: WeakSet::new(),
            dependents: WeakSet::new(),
            read_by: WeakMap::new(),
            reported_out_of_dependencies: WeakMap::new(),
            heirs: HashSet::default(),
        }
    }

    pub fn name(&self) -> &OYarn {
        &self.name
    }

    pub fn add_symbol(session: &mut SessionInfo, model_key: ModelKey, symbol: impl Into<ModelSymbolKey>) {
        MemberCache::clear(session);
        let key = symbol.into();
        let members = match key {
            ModelSymbolKey::Class(class_key) => {
                // set even if the class is already there, its `_inherit` and `_inherits` may have changed
                let model_class = ModelClass::new(session, class_key);
                let model_mgr = session.model_mgr_mut();
                for &parent in model_class.inherit.iter().chain(&model_class.inherits) {
                    let parent = &mut model_mgr[parent];
                    if parent.name != "base" {
                        parent.heirs.insert(model_key);
                    }
                }
                let (inherit, inherits) = (model_class.inherit.clone(), model_class.inherits.clone());
                match model_mgr[model_key].classes.insert(class_key, model_class) {
                    None => Self::members_given_by(session, key),
                    // evaluated again after a change of another file, that names its parents or has a base of it: the members
                    // that come and go are not its own
                    Some(previous) if previous.inherit != inherit || previous.inherits != inherits
                        || !Self::has_orm_bases_only(session, class_key) => None,
                    Some(_) => return,
                }
            },
            ModelSymbolKey::XmlRecord(xml_key) => {
                if !session.model_mgr_mut()[model_key].xml_symbols.insert(xml_key) {
                    return;
                }
                None
            },
        };
        let from_module = session.sync_odoo.symbol_table.find_module(key);
        Self::add_dependents_to_validation(session, model_key, from_module, members);

        if let ModelSymbolKey::XmlRecord(xml_key) = key {
            let model_name = session.model_mgr()[model_key].name.clone();
            session.st_mut().set_declared_model(xml_key, model_name);
        }
    }

    pub fn has_xml_symbols(&self, symbol_table: &SymbolTable) -> bool {
        !self.xml_symbols.is_empty(symbol_table)
    }

    pub fn add_xml_field_symbol(
        session: &mut SessionInfo,
        model_key: ModelKey,
        xml_field_symbol: XmlRecordKey,
    ) {
        MemberCache::clear(session);
        let model = &mut session.model_mgr_mut()[model_key];
        if model.xml_field_symbols.contains(&xml_field_symbol) {
            return;
        }
        model.xml_field_symbols.insert(xml_field_symbol);
        let from_module = session.sync_odoo.symbol_table.find_module(xml_field_symbol);
        let name = session.st()[xml_field_symbol].get_field_text(XmlFieldName::Name, session.st());
        let members = name.map(|name| HashSet::from_iter([oyarn!("{}", name)]));
        Self::add_dependents_to_validation(session, model_key, from_module, members);
    }

    pub fn remove_symbol(
        session: &mut SessionInfo,
        model_key: ModelKey,
        symbol: impl Into<ModelSymbolKey>,
        from_module: Option<ModuleKey>,
    ) {
        MemberCache::clear(session);
        let key = symbol.into();
        let model = &mut session.sync_odoo.model_mgr[model_key];
        match key {
            ModelSymbolKey::Class(class_key) => {
                model.classes.remove(&class_key);
                // drop the classes removed from the symbol table without going through this function
                model.classes.clear_invalid(&session.sync_odoo.symbol_table);
            },
            ModelSymbolKey::XmlRecord(xml_key) => model.xml_symbols.remove(&xml_key),
        }
        let members = Self::members_given_by(session, key);
        Self::add_dependents_to_validation(session, model_key, from_module, members);
    }

    /// Returns all XML defined fields' symbols
    pub fn get_xml_model_field_symbols(
        &self,
        symbol_table: &SymbolTable,
        from_module: Option<ModuleKey>,
    ) -> impl Iterator<Item = XmlRecordKey> {
        Self::filter_by_module(
            self.xml_field_symbols.iter_valid(symbol_table),
            symbol_table,
            from_module,
        )
    }

    pub fn get_python_symbols(&self, symbol_table: &SymbolTable) -> std::vec::IntoIter<ClassKey> {
        self.classes.iter_valid(symbol_table).map(|(class_key, _)| class_key).collect::<Vec<_>>().into_iter()
    }

    /// The Python classes of the model, with whether each is visible from `from_module`.
    pub fn classes_seen_from(&self, symbol_table: &SymbolTable, from_module: Option<ModuleKey>) -> Vec<(ClassKey, bool)> {
        self.classes.iter_valid(symbol_table).map(|(class_key, model_class)| (class_key, model_class.is_visible_from(symbol_table, from_module))).collect()
    }

    /// The Python classes of the model in the order Odoo builds it: the class that declares the
    /// model, then its extensions by the load order of their modules (the depth in the graph of
    /// `depends`, then the name), then by file and line within a module.
    pub fn classes_in_load_order(&self, symbol_table: &SymbolTable) -> Vec<ClassKey> {
        let mut depths: HashMap<OYarn, u32> = HashMap::default();
        self.classes.iter_valid(symbol_table)
            .map(|(class_key, model_class)| {
                let symbol: SymbolKey = class_key.into();
                let module = symbol_table.find_module(symbol).map(|module| symbol_table[module].dir_name.clone());
                let depth = module.as_ref().map(|name| Self::module_depth(symbol_table, name, &mut depths)).unwrap_or(u32::MAX);
                let path = symbol_table.get_file(symbol).map(|file| symbol_table.file_path(file).to_string());
                ((!model_class.is_main, depth, module, path, symbol_table.range(symbol).start()), class_key)
            })
            .sorted_by(|a, b| a.0.cmp(&b.0))
            .map(|(_, class_key)| class_key)
            .collect()
    }

    /// The depth of a module in the graph of `depends`, as Odoo sorts the modules to load: 0
    /// without dependency, else one more than its deepest dependency.
    fn module_depth(symbol_table: &SymbolTable, name: &OYarn, depths: &mut HashMap<OYarn, u32>) -> u32 {
        if let Some(depth) = depths.get(name) {
            return *depth;
        }
        // a cycle of manifests ends here
        depths.insert(name.clone(), 0);
        let depth = symbol_table.module_depends.get(name)
            .map(|depends| depends.iter().map(|depend| Self::module_depth(symbol_table, depend, depths) + 1).max().unwrap_or(0))
            .unwrap_or(0);
        depths.insert(name.clone(), depth);
        depth
    }

    /// Returns all model symbols, python classes first (see `classes_in_load_order`), then XML records
    fn get_all_symbols(&self, symbol_table: &SymbolTable) -> std::vec::IntoIter<ModelSymbolKey> {
        self.classes_in_load_order(symbol_table).into_iter()
            .map(ModelSymbolKey::from)
            .chain(self.xml_symbols.iter_valid(symbol_table).map(ModelSymbolKey::from))
            .collect::<Vec<_>>()
            .into_iter()
    }

    fn filter_by_module<T: Into<SymbolKey> + Copy>(
        iter: impl Iterator<Item = T>,
        symbol_table: &SymbolTable,
        from_module: Option<ModuleKey>,
    ) -> impl Iterator<Item = T> {
        iter.filter(move |sym| match from_module {
            None => true,
            Some(module_key) => {
                let module = symbol_table
                    .find_module((*sym).into())
                    .expect("Unreachable: Model should be declared in a module");
                ModuleSymbol::is_in_deps(symbol_table, module_key, &symbol_table[module].dir_name)
            }
        })
    }

    /// Returns all model symbols, python and XML
    pub fn get_model_symbols(
        &self,
        symbol_table: &SymbolTable,
        from_module: Option<ModuleKey>,
    ) -> impl Iterator<Item = ModelSymbolKey> {
        Self::filter_by_module(
            self.get_all_symbols(symbol_table),
            symbol_table,
            from_module,
        )
    }

    pub fn get_main_symbols(&self, session: &SessionInfo, from_module: Option<ModuleKey>) -> impl Iterator<Item = ModelSymbolKey> {
        let st = &session.sync_odoo.symbol_table;
        let main_symbols = self.classes.iter_valid(st)
            .filter(|(_, model_class)| model_class.is_main)
            .map(|(class_key, _)| ModelSymbolKey::from(class_key))
            .chain(self.xml_symbols.iter_valid(st).map(ModelSymbolKey::from))
            .sorted(); // Sort to get Classes first
        Self::filter_by_module(main_symbols, st, from_module)
    }

    pub fn model_in_deps(&self, session: &SessionInfo, from_module: ModuleKey) -> bool {
        self.get_main_symbols(session, Some(from_module))
            .next()
            .is_some()
    }

    pub fn has_symbols(&self, symbol_table: &SymbolTable) -> bool {
        self.classes.has_valid(symbol_table) || !self.xml_symbols.is_empty(symbol_table)
    }

    /// Return all (python) symbols that build this model.
    /// It returns the symbol and an optional string that represents the module name that should be added to dependencies to be used.
    pub fn all_model_classes_dependencies(
        &self,
        session: &SessionInfo,
        from_module: Option<ModuleKey>,
    ) -> impl Iterator<Item = ClassWithModule> {
        Self::attach_module_dependencies(
            self.get_python_symbols(session.st()),
            session.st(),
            from_module,
        )
    }

    fn attach_module_dependencies<T: Into<SymbolKey> + Copy>(
        iter: impl Iterator<Item = T>,
        symbol_table: &SymbolTable,
        from_module: Option<ModuleKey>,
    ) -> impl Iterator<Item = (T, Option<OYarn>)> {
        iter.map(move |sym| {
            let module = symbol_table
                .find_module(sym.into())
                .expect("Unreachable: Model should be declared in a module");
            let module_sym = &symbol_table[module];
            let dep = match from_module {
                None => None,
                Some(module_key) => {
                    if ModuleSymbol::is_in_deps(symbol_table, module_key, &module_sym.dir_name) {
                        None
                    } else {
                        Some(module_sym.dir_name.clone())
                    }
                }
            };
            (sym, dep)
        })
    }

    /// Returns the names of the fields that are computed by a given method, for all classes of the model and of the models it inherits
    pub fn get_method_computed_field_names(
        &self,
        session: &SessionInfo,
        from_module: Option<ModuleKey>,
        method_name: &str,
    ) -> HashSet<OYarn> {
        let st = &session.sync_odoo.symbol_table;
        let Some(model_key) = session.model_mgr().get_model_key(&self.name) else {
            return HashSet::default();
        };
        // the model and the models it inherits with `_inherit`, not the ones delegated with `_inherits`
        let mut walker = ModelClassesWalker::new(model_key);
        let mut result = HashSet::default();
        while let Some((classes, through_inherits)) = walker.next_model(session, from_module) {
            if through_inherits {
                break;
            }
            for (class, _) in classes {
                if let Some(computed) = st[class]._model.as_ref().and_then(|model_data| model_data.computes.get(method_name)) {
                    result.extend(computed.iter().cloned());
                }
            }
        }
        result
    }

    pub fn add_dependent(&mut self, symbol: SourceFileKey) {
        self.dependents.insert(symbol);
        // it is asked at any change
        self.read_by.remove(&symbol);
    }

    /// `file` is validated again when `member` changes in any module, also one that it does not depend on.
    pub fn add_reader_out_of_dependencies(&mut self, file: SourceFileKey, member: &str) {
        self.reported_out_of_dependencies.entry(file).or_default().insert(Some(oyarn!("{}", member)));
    }

    /// Whether a model that copies this one (`_name = 'b'` with `_inherit = 'a'`), at any depth, declares `member` too.
    pub fn is_declared_by_a_copy(session: &SessionInfo, model_key: ModelKey, member: &str) -> bool {
        let (st, model_mgr) = (session.st(), session.model_mgr());
        let mut pending = vec![model_key];
        let mut visited = HashSet::from_iter([model_key]);
        while let Some(parent) = pending.pop() {
            for &heir in model_mgr[parent].heirs.iter() {
                let classes = &model_mgr[heir].classes;
                if visited.contains(&heir) || !classes.iter_valid(st).any(|(_, class)| class.inherit.contains(&parent)) {
                    continue;
                }
                if classes.iter_valid(st).any(|(class, _)| !st.get_content_symbol(class.into(), member, u32::MAX).symbols.is_empty()) {
                    return true;
                }
                visited.insert(heir);
                pending.push(heir);
            }
        }
        false
    }

    /// The model, then those that have its members: they inherit it, at any depth of `_inherit` and `_inherits`.
    fn with_heirs(session: &SessionInfo, model_key: ModelKey) -> Vec<ModelKey> {
        let model_mgr = session.model_mgr();
        let mut models = vec![model_key];
        let mut visited = HashSet::from_iter([model_key]);
        let mut next = 0;
        while let Some(&parent) = models.get(next) {
            next += 1;
            for &heir in model_mgr[parent].heirs.iter() {
                // one that lost the class that inherits `parent` is no heir: the change of this class was told on its own
                if !visited.contains(&heir)
                    && model_mgr[heir].classes.iter_valid(session.st()).any(|(_, model_class)| model_class.takes_from(parent))
                {
                    visited.insert(heir);
                    models.push(heir);
                }
            }
        }
        models
    }

    /// The names of the members `symbol` gives to its model. `None` if they may be any: it declares the model, that comes and
    /// goes with it, or it gives it those of another model or of a class of Python too.
    pub fn members_given_by(session: &SessionInfo, symbol: ModelSymbolKey) -> Option<HashSet<OYarn>> {
        let ModelSymbolKey::Class(class) = symbol else { return None };
        let symbol = &session.st()[class];
        let data = symbol._model.as_ref()?;
        let extends = data.inherit.contains(&data.name) && data.inherits.is_empty()
            && data.inherit.iter().all(|parent| *parent == data.name || parent == "base");
        (extends && Self::has_orm_bases_only(session, class))
            .then(|| iter_symbol_keys(symbol).map(|&member| session.st().name(member).clone()).collect())
    }

    /// Whether the bases of the class are those of the ORM (`models.Model`..): no class of Python gives it members.
    pub fn has_orm_bases_only(session: &SessionInfo, class: ClassKey) -> bool {
        let symbol = &session.st()[class];
        !symbol.unknown_bases && !symbol.uncertain_bases && symbol.other_bases.is_empty()
            && symbol.bases.iter().all(|base| base.upgrade(session.st()).is_some_and(|base| {
                let tree = session.sync_odoo.get_main_entry_tree(base);
                tree.0.starts_with_strs(&["odoo", "models"]) || tree.0.starts_with_strs(&["odoo", "orm", "models"])
            }))
    }

    /// Members of the model change, in `module_change`: the files that use it, or a model that inherits it, are validated
    /// again. `members`: the names of those that change, `None` for any.
    pub fn add_dependents_to_validation(
        session: &mut SessionInfo,
        model_key: ModelKey,
        module_change: Option<ModuleKey>,
        members: Option<HashSet<OYarn>>,
    ) {
        let reads_them = |names: &HashSet<MemberName>| members.as_ref().is_none_or(|members| {
            names.iter().any(|name| name.as_ref().is_none_or(|name| members.contains(name)))
        });
        let mut asked = HashSet::default();
        for model in Self::with_heirs(session, model_key) {
            let st = session.st();
            let users = &session.model_mgr()[model];
            // with whether it may wait
            let mut files: Vec<(SourceFileKey, bool)> = users.dependents.iter_valid(st).map(|file| (file, model != model_key)).collect();
            files.extend(users.read_by.iter_valid(st).filter(|(_, names)| reads_them(names)).map(|(file, _)| (file, true)));
            files.retain(|&(file, _)| match (module_change, st.find_module(file)) {
                (Some(changed), Some(module)) => ModuleSymbol::is_in_deps(st, module, &st[changed].dir_name),
                _ => true,
            });
            files.extend(users.reported_out_of_dependencies.iter_valid(st).filter(|(_, names)| reads_them(names)).map(|(file, _)| (file, true)));
            for (file, may_wait) in files {
                if asked.insert(file) && !(may_wait && Self::left_until_opened(session, file)) {
                    SymbolTable::invalidate(session, file, BuildSteps::VALIDATION);
                }
            }
        }
    }

    /// The reports of a closed file out of the workspace are not shown. Hundreds of the files of Odoo use the heirs of a mixin
    /// of `mail`: they are not validated at each edit of it, but when they are opened (see `Odoo::handle_did_open`). Returns
    /// whether `file` is one of them, and notes that its reports are out of date.
    fn left_until_opened(session: &mut SessionInfo, file: SourceFileKey) -> bool {
        if session.st().in_workspace(file.into()) {
            return false;
        }
        // a file that is not read is, when it is opened
        let Some(info) = session.file_mgr().get_file_info(session.st().file_path(file)) else { return true };
        let info = &mut session.file_mgr_mut()[info];
        if !info.opened {
            info.validated_hash = None;
            // or they would be shown when it is opened, before those of the validation
            info.replace_diagnostics(DiagnosticSource::PY_VALIDATION, vec![]);
        }
        !info.opened
    }

    // Checks inherits, only needs **python classes**
    pub fn inherits_from(&self, session: &SessionInfo, base: ModelKey) -> bool {
        fn inner(this: &Model, session: &SessionInfo, base: ModelKey, checked: &mut HashSet<OYarn>) -> bool {
            if checked.contains(&this.name) {
                return false;
            }
            checked.insert(this.name.clone());
            let symbol_table = &session.sync_odoo.symbol_table;
            for class_key in this.get_python_symbols(symbol_table) {
                let Some(model_data) = &symbol_table[class_key]._model else {continue};
                for inherit in model_data.inherit.iter() {
                    if inherit == &session.model_mgr()[base].name {
                        return true;
                    }
                    if let Some(model_key) = session.model_mgr().get_model_key(inherit)
                        && inner(&session.model_mgr()[model_key], session, base, checked) {
                            return true;
                        }
                }
            }
            false
        }
        inner(self, session, base, &mut HashSet::default())
    }
}

/// A class of a model, with the module it is declared in
pub type ModelClassAndModule = (ClassKey, Option<ModuleKey>);

/// Lazily browses the classes of a model, one model at a time: first the classes of the model and of all the models
/// it inherits from with `_inherit`, then the classes of the models delegated with `_inherits`,
/// whether `_inherits` is declared by the model, by a model it inherits from (ex: a mixin), or by an `_inherits` model itself.
pub struct ModelClassesWalker {
    inherit_queue: VecDeque<ModelKey>,
    inherits_queue: VecDeque<ModelKey>,
    visited: HashSet<ModelKey>,
    through_inherits: bool,
}

impl ModelClassesWalker {
    pub fn new(model_key: ModelKey) -> Self {
        Self {
            inherit_queue: VecDeque::from([model_key]),
            inherits_queue: VecDeque::new(),
            visited: HashSet::default(),
            through_inherits: false,
        }
    }

    /// Returns the classes of the next model with their module, and whether this model is reached through `_inherits`
    /// (in which case only its fields are visible).
    /// Models reached with `_inherit` are always returned before the ones reached through `_inherits`.
    pub fn next_model(&mut self, session: &SessionInfo, from_module: Option<ModuleKey>) -> Option<(Vec<ModelClassAndModule>, bool)> {
        let st = &session.sync_odoo.symbol_table;
        let model_mgr = &session.sync_odoo.model_mgr;
        // visited is checked on pop, so that a model reached with both `_inherit` and `_inherits` is kept in the `_inherit` part
        let model_key = loop {
            let model_key = match self.inherit_queue.pop_front() {
                Some(model_key) => model_key,
                None => {
                    self.through_inherits = true;
                    self.inherits_queue.pop_front()?
                }
            };
            if self.visited.insert(model_key) {
                break model_key;
            }
        };
        let mut classes = vec![];
        let mut inherits = vec![];
        for (class_key, model_class) in model_mgr[model_key].classes.iter_valid(st) {
            if !model_class.is_visible_from(st, from_module) {
                continue;
            }
            classes.push((class_key, model_class.module.as_ref().map(|(module, _)| *module)));
            for &inherit_key in model_class.inherit.iter() {
                if !self.visited.contains(&inherit_key) {
                    self.inherit_queue.push_back(inherit_key);
                }
            }
            // of the same field of several models, Odoo keeps that of the last one
            for &inherits_key in model_class.inherits.iter().rev() {
                if !self.visited.contains(&inherits_key) {
                    inherits.push(inherits_key);
                }
            }
        }
        // the fields of a model are also those it has from its own `_inherits`
        if self.through_inherits {
            inherits.into_iter().rev().for_each(|inherits_key| self.inherits_queue.push_front(inherits_key));
        } else {
            self.inherits_queue.extend(inherits);
        }
        Some((classes, self.through_inherits))
    }
}
