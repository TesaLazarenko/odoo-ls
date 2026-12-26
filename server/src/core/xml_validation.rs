use crate::{constants::BuildStatus, core::{diagnostics::{Diag, create_diag}, entry_point::EntryPointMgr, file_mgr::{FileInfo, FileMgr}, model::ModelKey, odoo::{SyncOdoo, Unloaded}, symbols::{ModuleSymbol, storage::xml::xml_field_symbol::XmlFieldName, symbol_keys::SymbolKey}}, utils::{HashMap, HashSet, range_to_text_range}};

use tracing::info;

use crate::{constants::DiagnosticSource, core::{symbols::{storage::SymbolTable, symbol_keys::{XmlAssetKey, XmlDataKey, XmlDeleteKey, XmlMenuItemKey, XmlRecordKey, XmlTemplateKey}}}};
use crate::{
    constants::{BuildSteps, MissingDataSource, OYarn, DEBUG_STEPS},
    core::{
        diagnostics::DiagnosticCode,
        entry_point::{EntryPointKey, EntryPointType},
        symbols::symbol_keys::{ModuleKey, SourceFileKey, XmlFileKey},
    },
    oyarn,
    threads::SessionInfo,
    Sy,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum NumericKind {
    Integer,
    Float,
}

impl NumericKind {
    fn expected(self) -> &'static str {
        match self {
            NumericKind::Integer => "integer",
            NumericKind::Float => "float",
        }
    }
}

struct CachedModelFields {
    all: HashSet<OYarn>,
    numeric: HashMap<OYarn, NumericKind>,
}

pub struct XmlValidator {
    pub xml_symbol: XmlFileKey,
    pub is_in_main_ep: bool,
    module: ModuleKey,
    fields_cache: HashMap<OYarn, CachedModelFields>,
}

impl XmlValidator {

    pub fn new(entry: EntryPointKey, symbol: XmlFileKey, symbol_table: &SymbolTable, entry_point_mgr: &EntryPointMgr) -> Self {
        let is_in_main_ep = entry_point_mgr[entry].typ() == EntryPointType::MAIN || entry_point_mgr[entry].typ() == EntryPointType::ADDON;
        let module = symbol_table.find_module(symbol).unwrap();
        Self {
            xml_symbol: symbol,
            is_in_main_ep,
            module,
            fields_cache: HashMap::default(),
        }
    }

    pub fn validate(&mut self, session: &mut SessionInfo) {
        if !session.st().ready_for_step(self.xml_symbol.into(), BuildSteps::VALIDATION) {
            return;
        }
        // the templates of a file that does not parse come from a repair: nothing is said about it but the syntax error
        if session.st()[self.xml_symbol].repaired {
            session.st_mut().set_build_status(self.xml_symbol.into(), BuildSteps::VALIDATION, BuildStatus::DONE);
            return;
        }
        session.st_mut().set_build_status(self.xml_symbol.into(), BuildSteps::VALIDATION, BuildStatus::IN_PROGRESS);
        if DEBUG_STEPS {
            info!("VALIDATION - XML FILE: {}", &session.st()[self.xml_symbol].path);
        }
        let mut dependencies = vec![];
        let mut model_dependencies = vec![];
        let mut missing_model_dependencies = HashSet::default();
        let mut diagnostics = vec![];
        for data_key in session.st()[self.xml_symbol].data_symbols().iter().cloned().collect::<Vec<_>>() {
            self.validate_data(session, data_key, &mut diagnostics, &mut dependencies, &mut model_dependencies, &mut missing_model_dependencies);
        }
        for dep in dependencies.into_iter() {
            session.st_mut().add_dependency(self.xml_symbol.into(), dep, BuildSteps::VALIDATION, BuildSteps::ARCH_EVAL);
        }
        for &model in model_dependencies.iter() {
            session.model_mgr_mut()[model].add_dependent(self.xml_symbol.into());
        }
        let main_entry = session.sync_odoo.get_main_entry();
        if !missing_model_dependencies.is_empty() {
            session.ep_mgr_mut()[main_entry].not_found_symbols_for_models.insert(self.xml_symbol.into());
        }
        session.st_mut()[self.xml_symbol].not_found_models.extend(missing_model_dependencies.into_iter().map(|m| (m, BuildSteps::VALIDATION)));
        session.ep_mgr_mut()[main_entry].not_found_symbols_for_models.insert(self.xml_symbol.into());
        let (file_info, loaded) = FileMgr::get_or_recreate_file_info(session, self.xml_symbol.into());
        if !loaded {
            return;
        }
        // the widgets and view classes that no module registers
        let path = session.file_mgr()[file_info].uri.clone();
        if let Some(text) = session.file_mgr()[file_info].text_document().map(|text| text.contents().to_string()) {
            diagnostics.extend(crate::features::registry_keys::validate_xml(session, &path, &text, self.module, self.xml_symbol.into()));
            diagnostics.extend(crate::features::template_checks::validate_xml(session, &path, &text, self.xml_symbol.into()));
            diagnostics.extend(crate::features::view_checks::validate_xml(session, &path, &text, self.module, self.xml_symbol));
        }
        session.file_mgr_mut()[file_info].replace_diagnostics(DiagnosticSource::XML_VALIDATION, diagnostics);
        FileInfo::publish_diagnostics(session, file_info);
        session.st_mut().set_build_status(self.xml_symbol.into(), BuildSteps::VALIDATION, BuildStatus::DONE);
    }

    fn validate_data(&mut self, session: &mut SessionInfo, data: XmlDataKey, diagnostics: &mut Vec<Diag>, dependencies: &mut Vec<SourceFileKey>, model_dependencies: &mut Vec<ModelKey>, missing_model_dependencies: &mut HashSet<OYarn>) {
        let Some(_) = session.st().get_file((data).into()) else {
            return;
        };
        match data {
            XmlDataKey::XmlRecord(xml_data_record) => self.validate_record(session, xml_data_record, diagnostics, dependencies, model_dependencies, missing_model_dependencies),
            XmlDataKey::XmlMenuItem(xml_data_menu_item) => self.validate_menu_item(session, xml_data_menu_item, diagnostics, dependencies, model_dependencies, missing_model_dependencies),
            XmlDataKey::XmlTemplate(xml_data_template) => self.validate_template(session, xml_data_template, diagnostics, dependencies, model_dependencies, missing_model_dependencies),
            XmlDataKey::XmlDelete(xml_data_delete) => self.validate_delete(session, xml_data_delete, diagnostics, dependencies, model_dependencies, missing_model_dependencies),
            XmlDataKey::XmlAsset(xml_data_asset) => self.validate_asset(session, xml_data_asset, diagnostics, dependencies, model_dependencies, missing_model_dependencies),
        }
    }
    fn validate_record(&mut self, session: &mut SessionInfo, xml_data_record: XmlRecordKey, diagnostics: &mut Vec<Diag>, dependencies: &mut Vec<SourceFileKey>, model_dependencies: &mut Vec<ModelKey>, missing_model_dependencies: &mut HashSet<OYarn>) {
        let xml_record = &session.st()[xml_data_record];
        let (model_name, model_range) = &xml_record.model;
        let maybe_model = session.model_mgr().get_model_key(model_name);
        let model_exists = maybe_model.map(|m| session.model_mgr()[m].has_symbols(session.st())).unwrap_or(false);
        if !model_exists {
            missing_model_dependencies.insert(model_name.clone());
            let (model_name, model_range) = (model_name.clone(), model_range.clone());
            if !SyncOdoo::defer_to_unloaded(session, Unloaded::Model(&model_name), self.xml_symbol.into(), BuildSteps::VALIDATION) && !crate::core::odoo::is_unlisted_model(session, &model_name) {
                let range = range_to_text_range(model_range);
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS05056, &[&model_name], range));
                info!("Model '{}' does not exist", model_name);
            }
            return;
        }
        let Some(model) = maybe_model else {unreachable!();};
        model_dependencies.push(model);
        // Here we want ALL model definitions
        let main_symbols = session.model_mgr()[model].get_main_symbols(session, Some(self.module)).collect::<Vec<_>>();
        if main_symbols.is_empty() {
            missing_model_dependencies.insert(model_name.clone());
            let module_name = session.st().name(self.module);
            let range = range_to_text_range(model_range.clone());
            diagnostics.extend(create_diag(session, DiagnosticCode::OLS05055, &[model_name, module_name], range));
            info!("Model '{}' has no symbols in module '{}'", model_name, module_name);
            return;
        }

        dependencies.extend(
            main_symbols
            .iter().copied()
            .map(|sym|
                session.st().get_file(sym.into()).unwrap()
            )
        );
        let model_name = model_name.clone();
        if !self.fields_cache.contains_key(&model_name) {
            let py_fields = main_symbols.first().map(|&main_symbol| {
                SymbolTable::all_fields(main_symbol.into(), session, Some(self.module))
            }).unwrap_or_default();
            let mut numeric = HashMap::default();
            for (field_name, symbols) in &py_fields {
                let mut kind: Option<NumericKind> = None;
                let mut all_numeric = !symbols.is_empty();
                for &symbol in symbols {
                    let current = match symbol {
                        SymbolKey::Variable(_) => {
                            if SymbolTable::is_specific_field(session, symbol, &["Integer"]) {
                                Some(NumericKind::Integer)
                            } else if SymbolTable::is_specific_field(session, symbol, &["Float", "Monetary"]) {
                                Some(NumericKind::Float)
                            } else {
                                None
                            }
                        }
                        _ => None,
                    };
                    match (kind, current) {
                        (_, None) => {
                            all_numeric = false;
                            break;
                        }
                        (None, Some(current)) => kind = Some(current),
                        (Some(previous), Some(current)) if previous == current => {}
                        (Some(_), Some(_)) => {
                            all_numeric = false;
                            break;
                        }
                    }
                }
                if all_numeric && let Some(kind) = kind {
                    numeric.insert(field_name.clone(), kind);
                }
            }
            let xml_field_names_yarn = {
                session.model_mgr()[model]
                    .get_xml_model_field_symbols(session.st(), Some(self.module))
                    .filter_map(|rec_key| {
                        session.st()[rec_key]
                                .get_field_text(XmlFieldName::Name, session.st())
                    })
                    .map(OYarn::from)
            };
            let all_fields = py_fields
                .into_keys()
                .chain(xml_field_names_yarn)
                .collect::<HashSet<_>>();
            self.fields_cache.insert(model_name.clone(), CachedModelFields { all: all_fields, numeric });
        }
        let fields = self.fields_cache.get(&model_name).unwrap();
        self.validate_fields(session, xml_data_record, &fields.all, &fields.numeric, diagnostics, missing_model_dependencies);

        // For view-like records, register the XML file as a dependent of the
        // inner `<field name="model">target</field>` so find-refs on target's
        // Python methods/fields walks this XML.
        let inner_model_name = session.st()[xml_data_record]
            .get_field_text(XmlFieldName::Model, session.st())
            .map(|t| oyarn!("{}", t.trim()));
        if let Some(inner_model_name) = inner_model_name
            && !inner_model_name.is_empty() && inner_model_name != model_name
            && let Some(target_model) = session.model_mgr().get_model_key(&inner_model_name)
        {
            model_dependencies.push(target_model);
        }
    }

    /// An xml_id given to `ref`: `id` of the current module, or `module.id` of an installed one.
    fn validate_ref(&self, session: &mut SessionInfo, ref_key_val: &str, ref_key_range: ruff_text_size::TextRange, diagnostics: &mut Vec<Diag>) {
        let xml_id_split: Vec<_> = ref_key_val.split('.').collect();
        match xml_id_split.len() {
            0 => {}, // Should not happen
            1 => { // Local reference, check that it is not empty
                let ref_xml_id = xml_id_split[0];
                if ref_xml_id.is_empty() {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS05039, &[], ref_key_range));
                } else if let Some(module) = session.st().find_module(crate::core::symbols::symbol_keys::SymbolKey::from(self.xml_symbol)) {
                    let known = SyncOdoo::xml_id_is_known(session, module, ref_xml_id);
                    SyncOdoo::depend_on_xml_id(session, self.xml_symbol.into(), module, ref_xml_id, known);
                    if !known {
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS05001, &[], ref_key_range));
                    }
                }
            },
            2 => {
                let module_name = xml_id_split[0];
                if !session.sync_odoo.modules.contains_key(module_name) {
                    if !crate::core::odoo::is_data_pseudo_module(module_name) && !SyncOdoo::defer_to_unloaded(session, Unloaded::Module(module_name), self.xml_symbol.into(), BuildSteps::VALIDATION) {
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS05003, &[], ref_key_range));
                    }
                    return;
                }
                // the record must exist, in a module installed with the current one
                let module = session.sync_odoo.modules.get(module_name).and_then(|m| m.upgrade(session.st()));
                let known = module.is_some_and(|module| SyncOdoo::xml_id_is_known(session, module, xml_id_split[1]));
                if let Some(module) = module {
                    SyncOdoo::depend_on_xml_id(session, self.xml_symbol.into(), module, xml_id_split[1], known);
                }
                if !known {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS05001, &[], ref_key_range));
                    return;
                }
                if let Some(from_module) = session.st().find_module(crate::core::symbols::symbol_keys::SymbolKey::from(self.xml_symbol))
                    && !ModuleSymbol::is_in_deps(session.st(), from_module, &oyarn!("{}", module_name)) {
                        let from_name = session.st()[from_module].dir_name.clone();
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS05078, &[module_name, &from_name], ref_key_range));
                    }
            },
            _ => { // >= 2
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS05051, &[ref_key_val], ref_key_range));
            }
        }
    }

    fn validate_fields(
        &self,
        session: &mut SessionInfo,
        xml_data_record: XmlRecordKey,
        all_fields: &HashSet<OYarn>,
        numeric_fields: &HashMap<OYarn, NumericKind>,
        diagnostics: &mut Vec<Diag>,
        missing_model_dependencies: &mut HashSet<OYarn>,
    ) {
        let xml_record = &session.st()[xml_data_record];
        let fields = xml_record.fields().clone();
        //check each field in the record
        for (field_name, field_key) in &fields {
            let mut has_translation = false;
            if session.sync_odoo.version >= (18, 2) {
                // Check for translation
                // obs: some language codes contain "@", e.g. "sr@latin", so we only split once
                if let Some((_fname, lang_code)) = field_name.split_once("@") {
                    has_translation = true;

                    // Validate language code
                    if !session.sync_odoo.check_language_and_track(lang_code, self.xml_symbol.into()) {
                        diagnostics.extend(create_diag(session, DiagnosticCode::OLS05068, &[lang_code], session.st()[*field_key].range));
                    }
                }
            }
            // Validate field ref_key, and the `ref('...')` of its eval
            let ref_key = session.st()[*field_key].ref_key.clone();
            let eval_refs = session.st()[*field_key].eval_refs.clone();
            for (ref_key_val, ref_key_range) in ref_key.into_iter().chain(eval_refs) {
                self.validate_ref(session, &ref_key_val, ref_key_range, diagnostics);
            }
            let field = &session.st()[*field_key];
            //Check that the field belong to the model
            if all_fields.contains(field_name) {
                //Check specific attributes
                let (Some(field_text), Some(field_text_range)) = (field.text.as_ref(), field.text_range) else {
                    continue;
                };
                let field_text = field_text.clone();
                let record = &session.st()[xml_data_record];
                match (record.model.0.as_str(), field_name.as_str()) {
                    ("ir.ui.view", "model") | ("ir.actions.act_window", "res_model") => {
                        let model = session.model_mgr().get_model(field_text.as_str());
                        let model_exists = model.map(|m| m.has_symbols(session.st())).unwrap_or(false);
                        if !model_exists {
                            missing_model_dependencies.insert(Sy!(field_text.clone()));
                            let (field_text, record_model) = (field_text.clone(), record.model.0.clone());
                            if !SyncOdoo::defer_to_unloaded(session, Unloaded::Model(&field_text), self.xml_symbol.into(), BuildSteps::VALIDATION) && !crate::core::odoo::is_unlisted_model(session, &field_text) {
                                diagnostics.extend(create_diag(session, DiagnosticCode::OLS05056, &[&field_text, &record_model], field_text_range));
                            }
                        } else {
                            let model_in_deps = model
                                .is_some_and(|m| m.model_in_deps(session, self.module));
                            if !model_in_deps {
                                diagnostics.extend(create_diag(
                                    session,
                                    DiagnosticCode::OLS05055,
                                    &[field_text.as_str(), session.st().name(self.module)],
                                    field_text_range
                                ));
                            }
                        }
                    },
                    _ => {}
                }
                if let Some(kind) = numeric_fields.get(field_name)
                    && !field_text.contains("%(")
                    && !numeric_value_is_valid(*kind, field_text.as_str())
                {
                    diagnostics.extend(create_diag(
                        session,
                        DiagnosticCode::OLS05085,
                        &[field_text.as_str(), kind.expected(), field_name],
                        field_text_range,
                    ));
                }
            } else {
                let (record_model, field_range) = (session.st()[xml_data_record].model.0.clone(), field.range);
                if has_translation || crate::core::odoo::may_be_added_field_of(session, &record_model, field_name) {
                    continue;
                }
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS05057, &[field_name, &record_model], field_range));
            }
        }
    }

    fn validate_menu_item(&self, _session: &mut SessionInfo, _xml_data_menu_item: XmlMenuItemKey, _diagnostics: &mut Vec<Diag>, _dependencies: &mut Vec<SourceFileKey>, _model_dependencies: &mut Vec<ModelKey>, _missing_model_dependencies: &mut HashSet<OYarn>) {

    }

    fn validate_template(&self, session: &mut SessionInfo, xml_data_template: XmlTemplateKey, diagnostics: &mut Vec<Diag>, dependencies: &mut Vec<SourceFileKey>, _model_dependencies: &mut Vec<ModelKey>, _missing_model_dependencies: &mut HashSet<OYarn>) {
        if !self.is_in_main_ep {
            return;
        }
        self.validate_t_name_unicity(session, xml_data_template, diagnostics, dependencies);
        let for_web = session.st()[xml_data_template].is_web;
        if for_web {
            self.validate_t_calls_for_frontend(session, xml_data_template, diagnostics, dependencies, _model_dependencies, _missing_model_dependencies);
        } else {
            self.validate_t_calls_for_backend(session, xml_data_template, diagnostics, dependencies, _model_dependencies, _missing_model_dependencies);
        }
    }

    fn validate_t_name_unicity(&self, session: &mut SessionInfo, xml_data_template: XmlTemplateKey, diagnostics: &mut Vec<Diag>, dependencies: &mut Vec<SourceFileKey>) {
        let Some((t_name, _)) = session.st()[xml_data_template].t_name.clone() else {
            return;
        };
        // a template of the same name may be declared by a module that is not loaded
        if SyncOdoo::defer_template_name(session, &t_name, self.xml_symbol.into(), BuildSteps::VALIDATION) {
            return;
        }
        let Some(templates) = session.sync_odoo.js_templates.get(t_name.as_str()) else {
            return;
        };
        let others: Vec<XmlTemplateKey> = templates.iter_valid(session.st()).filter(|t| *t != xml_data_template).collect();
        if others.is_empty() {
            return;
        }
        for other in others {
            if let Some(file) = session.st().get_file(other.into())
                && file != self.xml_symbol.into() {
                dependencies.push(file);
            }
        }
        let range = session.st()[xml_data_template].range;
        diagnostics.extend(create_diag(session, DiagnosticCode::OLS05072, &[], range));
    }

    fn validate_t_calls_for_frontend(&self, session: &mut SessionInfo, xml_data_template: XmlTemplateKey, diagnostics: &mut Vec<Diag>, dependencies: &mut Vec<SourceFileKey>, _model_dependencies: &mut Vec<ModelKey>, _missing_model_dependencies: &mut HashSet<OYarn>) {
        let t_calls = session.st()[xml_data_template].t_calls.clone();
        for (t_call_name, t_call_range) in &t_calls {
            let t_call_str = t_call_name.as_str();
            if t_call_str.contains("{{") || t_call_str.contains("#{") {
                continue;
            }
            // declared by a module that is not loaded: loaded, then validated again
            if SyncOdoo::defer_template_name(session, t_call_str, self.xml_symbol.into(), BuildSteps::VALIDATION) {
                continue;
            }
            let Some(templates) = session.sync_odoo.js_templates.get(t_call_str) else {continue};
            if templates.is_empty(&session.sync_odoo.symbol_table) {
                session.st_mut()[self.xml_symbol].not_found_data_ids.insert(
                    MissingDataSource::TEMPLATE(t_call_name.clone()),
                    BuildSteps::VALIDATION,
                );
                let main_entry = session.sync_odoo.get_main_entry();
                session.ep_mgr_mut()[main_entry].not_found_data_ids.insert(self.xml_symbol.into());
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS05073, &[t_call_str], *t_call_range));
            } else {
                let mut found_one_valid = false;
                for template in templates.iter_valid(&session.sync_odoo.symbol_table) {
                    let module = session.st().find_module(template);
                    if let Some(module) = module {
                        let dir_name = &session.st()[module].dir_name;
                        if ModuleSymbol::is_in_deps(session.st(), self.module, dir_name) {
                            found_one_valid = true;
                            break;
                        }
                    }
                }
                // Check that the template's module is a declared dependency
                if !found_one_valid {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS05074, &[t_call_str, session.st().name(self.module)], *t_call_range));
                }
                // Add file-level dependencies so re-validation is triggered when the template changes
                for template_key in templates.iter_valid(session.st()) {
                    if let Some(xml_file) = session.st().get_file(template_key.into()) {
                        dependencies.push(xml_file);
                    }
                }
            }
        }
    }

    fn validate_t_calls_for_backend(&self, session: &mut SessionInfo, xml_data_template: XmlTemplateKey, diagnostics: &mut Vec<Diag>, dependencies: &mut Vec<SourceFileKey>, _model_dependencies: &mut Vec<ModelKey>, _missing_model_dependencies: &mut HashSet<OYarn>) {
        let Some(file) = session.st().get_file(xml_data_template.into()) else {return};
        let t_calls = session.st()[xml_data_template].t_calls.clone();
        for (t_call_name, t_call_range) in t_calls {
            let t_call_str = t_call_name.as_str();
            if t_call_str.contains("{{") || t_call_str.contains("#{") {
                continue;
            }
            if SyncOdoo::defer_xml_id(session, t_call_str, self.xml_symbol.into(), BuildSteps::VALIDATION) {
                continue;
            }
            let xml_ids = SyncOdoo::get_xml_ids(session, file, t_call_str, t_call_range, diagnostics);
            if xml_ids.is_empty(&session.sync_odoo.symbol_table) {
                // qualified, as the XML id is announced once built (`xml_arch_builder`)
                let qualified = if t_call_str.contains('.') { t_call_name.clone() } else { Sy!(format!("{}.{}", session.st()[self.module].dir_name, t_call_str)) };
                session.st_mut()[self.xml_symbol].not_found_data_ids.insert(
                    MissingDataSource::XML_ID(qualified),
                    BuildSteps::VALIDATION,
                );
                let main_entry = session.sync_odoo.get_main_entry();
                session.ep_mgr_mut()[main_entry].not_found_data_ids.insert(self.xml_symbol.into());
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS05073, &[t_call_str], t_call_range));
            } else {
                let mut found_one_valid = false;
                for template in xml_ids.iter_valid(&session.sync_odoo.symbol_table) {
                    let module = session.st().find_module(template);
                    if let Some(module) = module {
                        let dir_name = &session.st()[module].dir_name;
                        if ModuleSymbol::is_in_deps(session.st(), self.module, dir_name) {
                            found_one_valid = true;
                            break;
                        }
                    }
                }
                // Check that the template's module is a declared dependency
                if !found_one_valid {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS05074, &[t_call_str, session.st().name(self.module)], t_call_range));
                }
                // Add file-level dependencies so re-validation is triggered when the template changes
                for template_key in xml_ids.iter_valid(session.st()) {
                    if let Some(xml_file) = session.st().get_file(template_key.into()) {
                        dependencies.push(xml_file);
                    }
                }
            }
        }
    }

    fn validate_delete(&self, _session: &mut SessionInfo, _xml_data_delete: XmlDeleteKey, _diagnostics: &mut Vec<Diag>, _dependencies: &mut Vec<SourceFileKey>, _model_dependencies: &mut Vec<ModelKey>, _missing_model_dependencies: &mut HashSet<OYarn>) {

    }

    fn validate_asset(&self, _session: &mut SessionInfo, _xml_data_asset: XmlAssetKey, _diagnostics: &mut Vec<Diag>, _dependencies: &mut Vec<SourceFileKey>, _model_dependencies: &mut Vec<ModelKey>, _missing_model_dependencies: &mut HashSet<OYarn>) {

    }
}

/// Whether Odoo converts the XML text of a numeric field: `int(value)` or `float(value)`, as Python reads it.
fn numeric_value_is_valid(kind: NumericKind, text: &str) -> bool {
    match kind {
        NumericKind::Integer => crate::core::python_validator::is_python_int(text),
        NumericKind::Float => crate::core::python_validator::is_python_float(text),
    }
}
