use crate::{
    Sy, constants::{BuildStatus, BuildSteps, DEBUG_STEPS, DiagnosticSource, MissingDataSource}, core::{build_scheduler::BuildScheduler, diagnostics::{Diag, create_diag}, entry_point::{EntryPoint, EntryPointType}, file_mgr::FileInfoKey, symbols::{ModuleSymbol, SymbolTable, symbol_keys::{XmlDataKey, XmlId}}}, threads::SessionInfo, utils::TextRanged
};
use crate::
    core::{
        data_hooks,
        diagnostics::DiagnosticCode,
        symbols::{Buildable, symbol_keys::XmlFileKey},
    }
;
use roxmltree::Node;
use tracing::{info, error, warn};

/*
Struct made to load RelaxNG Odoo schemas and add hooks and specific OdooLS behavior on particular nodes.
*/
pub struct XmlArchBuilder {
    pub is_in_main_ep: bool,
    pub web_asset: bool,
    pub xml_symbol: XmlFileKey,
    /// The text of a file that does not parse and the repair its templates are read from (see
    /// [`Self::load_template_names_of_repair`]): a name with a byte that the repair changed is not one of the file.
    pub(super) repaired: Option<(String, String)>,
}

impl XmlArchBuilder {

    pub fn new(xml_symbol: XmlFileKey, web_asset: bool) -> Self {
        Self {
            is_in_main_ep: false,
            web_asset,
            xml_symbol,
            repaired: None,
        }
    }

    /// The template names of a web asset that does not parse, read from the repair of its text (`xml_repair`), for the files
    /// that name them (`t-call`, `static template`): the names of its templates and what they call, nothing else. The
    /// builder only registers the names: the diagnostics of the load are thrown away, no validation is queued and the
    /// symbol is marked so that none runs: a repaired tree never gives a diagnostic. Only for a file open in the editor.
    pub fn load_template_names_of_repair(&mut self, session: &mut SessionInfo, node: &Node, original: &str, repaired: &str) {
        if !session.st().ready_for_step(self.xml_symbol.into(), BuildSteps::ARCH) {
            return;
        }
        self.repaired = Some((original.to_string(), repaired.to_string()));
        session.st_mut()[self.xml_symbol].repaired = true;
        let path = session.st()[self.xml_symbol].path.clone();
        session.st_mut().dynamic_xml_ids.forget(&path);
        session.st_mut()[self.xml_symbol].set_build_status(BuildSteps::ARCH, BuildStatus::IN_PROGRESS);
        let ep = session.st().get_entry(self.xml_symbol);
        self.is_in_main_ep = session.ep_mgr()[ep].typ() == EntryPointType::MAIN || session.ep_mgr()[ep].typ() == EntryPointType::ADDON;
        let mut thrown_away = vec![];
        self.load_frontend_data(session, node, &mut thrown_away);
        session.st_mut()[self.xml_symbol].set_build_status(BuildSteps::ARCH, BuildStatus::DONE);
    }

    /// An end offset of the tree, in the text of the file: the closing tags that the repair appends are not in it.
    pub(super) fn end_in_file(&self, end: usize) -> usize {
        self.repaired.as_ref().map_or(end, |(original, _)| end.min(original.len()))
    }

    /// A byte of `range` is not the one of the file: the repair changed it.
    pub(super) fn is_repaired_in(&self, range: ruff_text_size::TextRange) -> bool {
        let Some((original, repaired)) = &self.repaired else { return false };
        let range = range.start().to_usize()..range.end().to_usize();
        original.get(range.clone()) != repaired.get(range)
    }

    pub fn load_arch(&mut self, session: &mut SessionInfo, file_info: FileInfoKey, node: &Node) {
        if !session.st().ready_for_step(self.xml_symbol.into(), BuildSteps::ARCH) {
            return;
        }
        let mut diagnostics = vec![];
        let path = session.st()[self.xml_symbol].path.clone();
        session.st_mut().dynamic_xml_ids.forget(&path);
        session.st_mut()[self.xml_symbol].repaired = false;
        session.st_mut()[self.xml_symbol].set_build_status(BuildSteps::ARCH, BuildStatus::IN_PROGRESS);
        if DEBUG_STEPS {
            info!("ARCH       - XML: {}", session.st()[self.xml_symbol].path);
        }
        let ep = session.st().get_entry(self.xml_symbol);
        self.is_in_main_ep = session.ep_mgr()[ep].typ() == EntryPointType::MAIN || session.ep_mgr()[ep].typ() == EntryPointType::ADDON;
        if self.web_asset {
            self.load_frontend_data(session, node, &mut diagnostics);
        } else {
            self.load_odoo_openerp_data(session, node, &mut diagnostics);
        }
        session.st_mut()[self.xml_symbol].set_build_status(BuildSteps::ARCH, BuildStatus::DONE);
        session.file_mgr_mut()[file_info].replace_diagnostics(DiagnosticSource::XML_ARCH, diagnostics);
        BuildScheduler::queue(session, self.xml_symbol);
    }

    pub fn on_operation_creation(
        &self,
        session: &mut SessionInfo,
        id: Option<String>,
        t_name: Option<String>,
        node: &Node,
        xml_data: XmlDataKey,
        diagnostics: &mut Vec<Diag>
    ) {
        if !self.is_in_main_ep {
            return;
        }
        if let Some(id) = id {
            let module = session.st().find_module(self.xml_symbol);
            let Some(module) = module else {
                warn!("Module not found for id: {}", id);
                return;
            };
            let id_split = id.split(".").collect::<Vec<&str>>();
            if id_split.len() > 2 {
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS05051, &[&id], node.text_range()));
                return;
            }
            let id = id_split.last().unwrap().to_string();
            let mut xml_module = module;
            if id_split.len() == 2 {
                let module_name = Sy!(id_split.first().unwrap().to_string());
                if let Some(module) = session.sync_odoo.modules.get(&module_name).and_then(|m| m.upgrade(session.st())) {
                    xml_module = module;
                } else {
                    // the id of a module that is not loaded: loaded, then this file built again
                    crate::core::odoo::SyncOdoo::defer_to_unloaded(session, crate::core::odoo::Unloaded::Module(&module_name), self.xml_symbol.into(), BuildSteps::ARCH);
                }
            }
            if let XmlDataKey::XmlRecord(record) = xml_data {
                data_hooks::on_record_creation(session, self.xml_symbol.into(), record);
            }
            // the files waiting for it recorded it qualified (`module.id`, as `t-call` and CSV give it)
            {
                let qualified = Sy!(format!("{}.{}", session.st()[xml_module].dir_name, id));
                let main_entry = session.sync_odoo.get_main_entry();
                EntryPoint::search_rebuild_for_data_id(session, main_entry, MissingDataSource::XML_ID(qualified));
            }
            ModuleSymbol::insert_xml_id(session.st_mut(), xml_module, Sy!(id), XmlId::from(xml_data));
        }
        if let Some(t_name) = t_name {
            let Some(template) = xml_data.as_xml_template_key() else {
                error!("Template data is not a XmlTemplateKey for t-name: {}", t_name);
                return;
            };
            // If there is already a registered template with this t-name, we should 
            // retrigger its validation (maybe it does not depend on this current file yet)
            // This is not done at validation level as it could cause infinite loops
            let mut others = vec![];
            if let Some(templates) = session.sync_odoo.js_templates.get(&t_name) {
                for other in templates.iter_valid(session.st()) {
                    if let Some(file) = session.st().get_file(other.into())
                        && file != self.xml_symbol.into()
                        && !others.contains(&file) {
                        others.push(file);
                    }
                }
            }
            for file in others {
                if session.st().build_status(file.into(), BuildSteps::VALIDATION) == BuildStatus::DONE {
                    SymbolTable::invalidate(session, file, BuildSteps::VALIDATION);
                }
            }
            {
                let main_entry = session.sync_odoo.get_main_entry();
                EntryPoint::search_rebuild_for_data_id(session, main_entry, MissingDataSource::TEMPLATE(Sy!(t_name.clone())));
            }
            session.sync_odoo.js_templates.entry(t_name).or_default().insert(template);
        }
    }
}
