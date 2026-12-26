//! The checks of the arch of the views: OLS05086 a field that the model does not have (`<field name>`, also in the view
//! of a relational field, and the fields named in `invisible`, `domain`, `context`, `xpath`...), OLS05087 a method that a
//! button of type object calls and that the model does not have. The model of each element is the one of the definition
//! and of the references ([`XmlScope`], [`xml_expressions`]); nothing is told where it is not known, nor on a model that
//! is not known entirely.

use std::ops::Range;

use roxmltree::Node;

use crate::constants::{BuildSteps, OYarn};
use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::model::{ModelClassesWalker, ModelKey};
use crate::core::odoo::{SyncOdoo, Unloaded, may_be_added_field_of};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::storage::module_symbol::ModuleSymbol;
use crate::core::symbols::symbol_keys::{ModuleKey, SymbolKey, XmlFileKey};
use crate::features::xml_ast_utils::{XmlAstUtils, XmlScope};
use crate::features::xml_expressions::{self, FieldMention};
use crate::features::xml_repair;
use crate::threads::SessionInfo;
use crate::utils::{HashMap, HashSet, range_to_text_range};

struct Checker {
    module: ModuleKey,
    file: XmlFileKey,
    /// Whether the model is known entirely.
    known_models: HashMap<ModelKey, bool>,
    /// The members looked up, with whether the model has them.
    members: HashMap<(ModelKey, String), bool>,
    diagnostics: Vec<Diag>,
}

/// The diagnostics of the views of an XML file, which is checked again when one of the models they name changes. Nothing
/// for a text that does not parse, nor for a file that is neither in the workspace nor open.
pub fn validate_xml(
    session: &mut SessionInfo,
    path: &str,
    text: &str,
    module: ModuleKey,
    file: XmlFileKey,
) -> Vec<Diag> {
    if !text.contains("ir.ui.view") {
        return vec![];
    }
    if !SyncOdoo::is_in_workspace_or_entry(session, path)
        && !session.sync_odoo.opened_files.iter().any(|opened| opened == path)
    {
        return vec![];
    }
    let mut buffer = String::new();
    let Some(tree) = xml_repair::parse(text, &mut buffer) else {
        return vec![];
    };
    if tree.repaired {
        return vec![];
    }
    // a module that this one depends on is not found: it may declare any member
    let st = session.st();
    if st[module].get_all_depends().iter().any(|depend| !st.module_depends.contains_key(depend)) {
        return vec![];
    }
    let mut checker =
        Checker { module, file, known_models: HashMap::default(), members: HashMap::default(), diagnostics: vec![] };
    let root_scope = XmlScope { module: Some(module), ..XmlScope::default() };
    let root = tree.document.root_element();
    let scope = root_scope.for_children(session, &root);
    for child in root.children() {
        checker.visit(session, &child, scope);
    }
    for model in checker.known_models.into_keys() {
        session.model_mgr_mut()[model].add_dependent(file.into());
    }
    checker.diagnostics
}

impl Checker {
    fn visit<'a>(&mut self, session: &mut SessionInfo, node: &Node<'a, '_>, scope: XmlScope<'a>) {
        let in_view = scope.in_view_arch && !scope.in_qweb_template;
        if node.is_text() {
            if in_view {
                let mentions = xml_expressions::text_mentions(session, node, &scope, None);
                self.check_mentions(session, &mentions);
            }
            return;
        }
        if !node.is_element() {
            return;
        }
        if in_view {
            self.check_name(session, node, &scope);
            let mut mentions = xml_expressions::element_mentions(session, node, &scope, None);
            // the `for` of a label is also the id of an element, and the widgets may take the names of the others for
            // something else, or do without the field
            let skipped: Vec<Range<usize>> = node
                .attributes()
                .filter(|attribute| {
                    matches!(
                        (node.tag_name().name(), attribute.name()),
                        ("label", "for") | ("field", "options" | "avatar_field" | "groupby")
                    )
                })
                .map(|attribute| attribute.range_value())
                .collect();
            mentions.retain(|mention| {
                // `//button[@name='x']` selects a button of the view that is extended, of any type
                !(mention.method && node.has_tag_name("xpath"))
                    && !mention
                        .segments
                        .iter()
                        .any(|(_, range)| skipped.iter().any(|skipped| skipped.contains(&range.start)))
            });
            self.check_mentions(session, &mentions);
        }
        let scope = scope.for_children(session, node);
        for child in node.children() {
            self.visit(session, &child, scope);
        }
    }

    /// `<field name="x"/>`, and `<button name="x" type="object"/>`. One with a `position` selects an element of the view
    /// that is extended.
    fn check_name(&mut self, session: &mut SessionInfo, node: &Node, scope: &XmlScope) {
        let is_method = match node.tag_name().name() {
            "field" => false,
            // `special` closes the dialog: Odoo reads neither the type nor the name
            "button" if node.attribute("type") == Some("object") && !node.has_attribute("special") => true,
            _ => return,
        };
        let Some(attribute) = node.attribute_node("name").filter(|_| !node.has_attribute("position")) else {
            return;
        };
        let name = attribute.value();
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return;
        }
        if let Some(model) = scope.model_name(session) {
            self.check_member(session, &model, name, attribute.range_value(), is_method);
        }
    }

    fn check_mentions(&mut self, session: &mut SessionInfo, mentions: &[FieldMention]) {
        for mention in mentions {
            // `default_x` in a context: Odoo ignores the default of a field that the model does not have; `true`: read by
            // the web client only
            if mention.lead > 0 || matches!(mention.segments.as_slice(), [(name, _)] if matches!(name.as_str(), "true" | "false" | "null")) {
                continue;
            }
            let mut model = mention.model.clone();
            for (index, (name, range)) in mention.segments.iter().enumerate() {
                if !self.check_member(session, &model, name, range.clone(), mention.method)
                    || index + 1 == mention.segments.len()
                {
                    break;
                }
                // the part of a date, a property: no field
                let Some(comodel) = XmlAstUtils::field_comodel(session, &model, name) else {
                    break;
                };
                model = session.model_mgr()[comodel].name().clone();
            }
        }
    }

    /// Whether the model has the member; reports it when it surely does not.
    fn check_member(
        &mut self,
        session: &mut SessionInfo,
        model_name: &OYarn,
        name: &str,
        range: Range<usize>,
        is_method: bool,
    ) -> bool {
        let Some(model) = session.model_mgr().get_model_key(model_name) else {
            return false;
        };
        if !self.is_known(session, model) {
            return false;
        }
        let key = (model, name.to_string());
        let has_member = match self.members.get(&key) {
            Some(known) => *known,
            None => {
                let known = self.has_member(session, model, name, is_method);
                self.members.insert(key, known);
                known
            }
        };
        if has_member {
            return true;
        }
        let code = if is_method { DiagnosticCode::OLS05087 } else { DiagnosticCode::OLS05086 };
        let diagnostic = create_diag(session, code, &[name, model_name], range_to_text_range(range));
        if let Some(diagnostic) = diagnostic {
            let names = Self::member_names(session, model, self.module, is_method);
            self.diagnostics.push(diagnostic.with_suggestions(name, names));
        }
        false
    }

    /// Whether the model has the member in any module, also in one that is not loaded: it is loaded, and the file is
    /// validated again.
    fn has_member(&self, session: &mut SessionInfo, model: ModelKey, name: &str, is_method: bool) -> bool {
        let model_name = session.model_mgr()[model].name().clone();
        let found = XmlAstUtils::resolve_member_on_model(session, &model_name, name, None, false);
        let st = session.st();
        let is_of_dependencies = found.iter().any(|&symbol| {
            st.find_module(symbol).is_none_or(|other| ModuleSymbol::is_in_deps(st, self.module, &st[other].dir_name))
        });
        if is_of_dependencies {
            return true;
        }
        session.model_mgr_mut()[model].add_reader_out_of_dependencies(self.file.into(), name);
        if !found.is_empty() {
            return true;
        }
        let is_added = if is_method {
            Self::is_of_base_model(session, model, name) || session.st().runtime_fields.may_set(name)
        } else {
            // up to Odoo 18, `fields_get` adds a field for each group and category of groups
            let is_of_groups = model_name == "res.users"
                && session.sync_odoo.version < (19, 0)
                && (name.starts_with("sel_groups_") || name.starts_with("in_group_"));
            is_of_groups || may_be_added_field_of(session, &model_name, name)
        };
        let member = Unloaded::Member { model: &model_name, name };
        is_added || SyncOdoo::defer_to_unloaded(session, member, self.file.into(), BuildSteps::VALIDATION)
    }

    /// Whether the method `name` comes from `BaseModel`, or from another class that is no model: `action_archive`.
    fn is_of_base_model(session: &mut SessionInfo, model: ModelKey, name: &str) -> bool {
        let main = session.model_mgr()[model].get_main_symbols(session, None).find(|main| main.as_class_key().is_some());
        main.is_some_and(|main| {
            let found =
                SymbolTable::get_member_symbol(session, main.into(), name, None, false, false, false, true, false);
            !found.0.is_empty()
        })
    }

    /// Whether every class of the model and of those it inherits is known, with its bases.
    fn is_known(&mut self, session: &mut SessionInfo, model: ModelKey) -> bool {
        if let Some(known) = self.known_models.get(&model) {
            return *known;
        }
        let known = Self::has_known_classes(session, model);
        self.known_models.insert(model, known);
        known
    }

    fn has_known_classes(session: &mut SessionInfo, model: ModelKey) -> bool {
        // extended only: the module that declares it is not found
        if !session.model_mgr()[model].get_main_symbols(session, None).any(|main| main.as_class_key().is_some()) {
            return false;
        }
        let mut pending = vec![];
        let mut walker = ModelClassesWalker::new(model);
        while let Some((classes, _)) = walker.next_model(session, None) {
            if classes.is_empty() {
                return false;
            }
            pending.extend(classes.into_iter().map(|(class, _)| class));
        }
        let mut seen = HashSet::default();
        while let Some(class) = pending.pop() {
            if !seen.insert(class) {
                continue;
            }
            let symbol = &session.st()[class];
            if symbol.unknown_bases || symbol.uncertain_bases {
                return false;
            }
            for base in symbol.bases.iter() {
                let Some(base) = base.upgrade(session.st()) else {
                    return false;
                };
                pending.push(base);
            }
        }
        true
    }

    /// The names that may be meant instead of one the model does not have.
    fn member_names(session: &mut SessionInfo, model: ModelKey, module: ModuleKey, is_method: bool) -> Vec<String> {
        let main = session.model_mgr()[model].get_main_symbols(session, Some(module)).next();
        let Some(main) = main else {
            return vec![];
        };
        if !is_method {
            return SymbolTable::all_fields(main.into(), session, Some(module))
                .into_keys()
                .map(|name| name.to_string())
                .collect();
        }
        let classes: Vec<_> = session.model_mgr()[model].get_python_symbols(session.st()).collect();
        let st = session.st();
        classes
            .into_iter()
            .flat_map(|class| st.all_symbols(class.into()))
            .filter(|symbol| matches!(symbol, SymbolKey::Function(_)))
            .map(|symbol| st.name(symbol).to_string())
            .filter(|name| !name.starts_with('_'))
            .collect()
    }
}
