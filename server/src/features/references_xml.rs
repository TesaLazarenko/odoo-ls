use crate::{
    constants::SymType, core::{
        file_mgr::FileMgr,
        symbols::{
            storage::SymbolTable, symbol_keys::{ModuleKey, SymbolKey, XmlFileKey}
        },
    }, features::{references::ReferenceTarget, xml_ast_utils::{XmlAstUtils, XmlScope}, xml_expressions}, threads::SessionInfo, utils::HashSet
};
use lsp_types::Location;
use roxmltree::Node;
use std::ops::Range;

pub enum XmlAstReferenceVisitor {

}

impl XmlAstReferenceVisitor {

    pub fn search_target(session: &mut SessionInfo, file_symbol: XmlFileKey, root: roxmltree::Node, target: &ReferenceTarget) -> Vec<Location> {
        let mut results = vec![];
        let from_module = session.st().find_module(file_symbol);
        for node in root.children() {
            XmlAstReferenceVisitor::visit_node(session, &node, from_module, XmlScope::default(), &mut results, target);
        }
        let path = session.st()[file_symbol].path.clone();
        let uri = FileMgr::pathname2uri(&path);
        
        results.iter().map(|range|
            Location {
                uri: uri.clone(),
                range: FileMgr::std_range_to_range(session, &path, range),
            }
        ).collect()
    }

    fn visit_node<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, from_module: Option<ModuleKey>, scope: XmlScope<'a>, results: &mut Vec<Range<usize>>, target: &ReferenceTarget) {
        if node.is_element() {
            XmlAstReferenceVisitor::scan_xml_id_refs_of_element(session.st(), node, from_module, target, results);
            // the `t-call` of a server QWeb template names another template by its XML id
            if scope.in_qweb_template
                && let Some(attr) = node.attribute_node("t-call")
                && XmlAstUtils::is_static_t_call(attr.value())
                && XmlAstReferenceVisitor::test_attr_as_xml_id(session.st(), &attr, from_module, target) {
                    results.push(attr.range_value());
                }
            // the fields of the expressions of a view (modifiers, domains, xpaths, context)
            if scope.in_view_arch
                && let ReferenceTarget::Symbols(targets) = target
            {
                let names = XmlAstReferenceVisitor::member_names(session, targets);
                if !names.is_empty() {
                    let mentions = xml_expressions::element_mentions(session, node, &scope, Some(&names));
                    XmlAstReferenceVisitor::search_mentions(session, &mentions, &names, targets, results);
                }
            }
            match node.tag_name().name()  {
                "record" => {
                    XmlAstReferenceVisitor::visit_record(session, node, from_module, scope, results, target);
                }
                "field" => {
                    XmlAstReferenceVisitor::visit_field(session, node, from_module, scope, results, target);
                },
                "menuitem" => {
                    XmlAstReferenceVisitor::visit_menu_item(session, node, from_module, scope, results, target);
                },
                "template" => {
                    XmlAstReferenceVisitor::visit_template(session, node, from_module, scope, results, target);
                }
                "button" => {
                    XmlAstReferenceVisitor::visit_button(session, node, from_module, scope, results, target);
                }
                "function" => {
                    // `<function model="x" name="method">`: the model whose method is called
                    if let Some(attr) = node.attribute_node("model") {
                        XmlAstReferenceVisitor::test_model_attr(session, &attr, results, target);
                    }
                    for child in node.children() {
                        XmlAstReferenceVisitor::visit_node(session, &child, from_module, scope, results, target);
                    }
                }
                _ => {
                    for child in node.children() {
                        XmlAstReferenceVisitor::visit_node(session, &child, from_module, scope, results, target);
                    }
                }
            }
        } else if node.is_text() {
            XmlAstReferenceVisitor::visit_text(session, node, from_module, scope, results, target);
        }
    }

    /// `<button name="method_x" type="object">` invokes a method on the current
    /// record's model. When the rename/find-refs target is a method (Function on
    /// a model class), match the button's `name` value against the method name
    /// AND verify the surrounding `record_model` matches the method's class model.
    fn visit_button<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, from_module: Option<ModuleKey>, scope: XmlScope<'a>, results: &mut Vec<Range<usize>>, target: &ReferenceTarget) {
        let is_action_type = node.attribute("type") == Some("action");
        if !is_action_type
            && let ReferenceTarget::Symbols(targets) = target
        {
            for attr in node.attributes() {
                if attr.name() != "name" { continue; }
                let Some(record_model) = scope.model_name(session) else { continue; };
                for &target_fn in targets.iter() {
                    let SymbolKey::Function(target_fn) = target_fn else { continue; };
                    if session.st()[target_fn].name != attr.value() { continue; }
                    let target_class = session.st().get_in_parents(target_fn.into(), &[SymType::CLASS], true);
                    let Some(SymbolKey::Class(target_class)) = target_class else { continue; };
                    let Some(target_model) = session.st()[target_class]._model.as_ref() else { continue; };
                    if target_model.name == *record_model {
                        results.push(attr.range_value());
                        break;
                    }
                }
            }
        }
        for child in node.children() {
            XmlAstReferenceVisitor::visit_node(session, &child, from_module, scope, results, target);
        }
    }

    /// The `model` attribute of `<record>` or `<function>`, when it is the target.
    fn test_model_attr(session: &SessionInfo, attr: &roxmltree::Attribute, results: &mut Vec<Range<usize>>, target: &ReferenceTarget) {
        match target {
            ReferenceTarget::String(s) => {
                if attr.value() == s {
                    results.push(attr.range_value());
                }
            },
            ReferenceTarget::Symbols(s) => {
                if s.iter().any(|&sym| matches!(sym, SymbolKey::Class(class_key)
                    if session.st()[class_key]._model.as_ref().is_some_and(|model| model.name == attr.value()))) {
                        results.push(attr.range_value());
                    }
            }
        }
    }

    fn visit_record<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, from_module: Option<ModuleKey>, mut scope: XmlScope<'a>, results: &mut Vec<Range<usize>>, target: &ReferenceTarget) {
        for attr in node.attributes() {
            if attr.name() == "model" {
                scope.record_model = Some(attr.value());
                scope.subview_model = None;
                XmlAstReferenceVisitor::test_model_attr(session, &attr, results, target);
            } else if attr.name() == "id"
                && XmlAstReferenceVisitor::test_attr_as_xml_id(session.st(), &attr, from_module, target) {
                    results.push(attr.range_value());
                }
        }
        if scope.record_model == Some("ir.ui.view") {
            scope.view_target_model = XmlAstUtils::view_target_model(node);
        }
        for child in node.children() {
            XmlAstReferenceVisitor::visit_node(session, &child, from_module, scope, results, target);
        }
    }

    fn visit_field<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, from_module: Option<ModuleKey>, scope: XmlScope<'a>, results: &mut Vec<Range<usize>>, target: &ReferenceTarget) {
        let mut child_scope = scope;
        for attr in node.attributes() {
            if attr.name() == "name" {
                child_scope.field_name = Some(attr.value());
                let ReferenceTarget::Symbols(targets) = target else {continue;};
                let Some(model_name) = scope.model_name(session) else {continue;};
                for &target in targets.iter() {
                    let SymbolKey::Variable(target) = target else {continue;};
                    if !SymbolTable::is_field(session, target.into()) {continue;}
                    if session.st()[target].name != attr.value() {continue;}
                    //field name matches, but we still have to check model is the same
                    let field_model = session.st().get_in_parents(target.into(), &[SymType::CLASS], true);
                    let Some(SymbolKey::Class(field_model)) = field_model else {continue;};
                    let Some(model) = session.st()[field_model]._model.as_ref() else {continue;};
                    if model.name == *model_name {
                        results.push(attr.range_value());
                        break;
                    }
                }
            } else if attr.name() == "ref"
                && XmlAstReferenceVisitor::test_attr_as_xml_id(session.st(), &attr, from_module, target) {
                    results.push(attr.range_value());
                }
        }
        // Inside a view's `<field name="arch">`, sub-elements resolve against the
        // view's target model (captured at the ir.ui.view record), not the
        // surrounding ir.ui.view itself.
        if node.attribute("name") == Some("arch") {
            child_scope.in_view_arch = true;
            if let Some(target) = scope.view_target_model {
                child_scope.record_model = Some(target);
                child_scope.subview_model = None;
            }
        }
        let child_scope = child_scope.for_field_children(session, node);
        for child in node.children() {
            XmlAstReferenceVisitor::visit_node(session, &child, from_module, child_scope, results, target);
        }
    }

    fn visit_text(session: &mut SessionInfo, node: &Node, _from_module: Option<ModuleKey>, scope: XmlScope, results: &mut Vec<Range<usize>>, target: &ReferenceTarget) {
        let (Some(_model), Some(field)) = (
            scope.record_model.filter(|m| !m.is_empty()),
            scope.field_name.filter(|f| !f.is_empty()),
        ) else {
            return;
        };
        if (field == "model" || field == "res_model")
            && let ReferenceTarget::Symbols(targets) = target
                && targets.iter().any(|&sym| matches!(sym, SymbolKey::Class(class_key)
                    if session.st()[class_key]._model.as_ref().is_some_and(|model| model.name == node.text().unwrap()))) {
                        results.push(node.range());
                    }
        // the domain of an action
        if let ReferenceTarget::Symbols(targets) = target {
            let names = XmlAstReferenceVisitor::member_names(session, targets);
            if !names.is_empty() {
                let mentions = xml_expressions::text_mentions(node, &scope, Some(&names));
                XmlAstReferenceVisitor::search_mentions(session, &mentions, &names, targets, results);
            }
        }
    }

    /// The names of the fields and methods of models among `targets`.
    fn member_names(session: &SessionInfo, targets: &HashSet<SymbolKey>) -> Vec<String> {
        let mut names: Vec<String> = targets.iter()
            .filter(|&&target| matches!(target.typ(), SymType::VARIABLE | SymType::FUNCTION)
                && session.st().parent(target).is_some_and(|parent| parent.typ() == SymType::CLASS))
            .map(|&target| session.st().name(target).to_string())
            .collect();
        names.sort();
        names.dedup();
        names
    }

    /// The segments of `mentions` that name one of `targets`: a field (a method for a button) of
    /// the same name, of a class of the model the segment is looked up on.
    fn search_mentions(session: &mut SessionInfo, mentions: &[xml_expressions::FieldMention], names: &[String], targets: &HashSet<SymbolKey>, results: &mut Vec<Range<usize>>) {
        for mention in mentions {
            for (index, (name, range)) in mention.segments.iter().enumerate() {
                if !names.contains(name) {
                    continue;
                }
                let resolved = xml_expressions::resolve_mention(session, mention, index, None);
                let Some((model, _)) = resolved.get(index) else { break };
                let found = targets.iter().any(|&target| {
                    let kind_matches = if mention.method { target.typ() == SymType::FUNCTION } else { SymbolTable::is_field(session, target) };
                    kind_matches && session.st().name(target).as_str() == name.as_str()
                        && matches!(session.st().get_in_parents(target, &[SymType::CLASS], true), Some(SymbolKey::Class(class))
                            if session.st()[class]._model.as_ref().is_some_and(|m| m.name == *model))
                });
                if found {
                    results.push(range.clone());
                }
            }
        }
    }

    /// The XML ids any element can name: `%(id)d` in an attribute, `ref('id')` in an `eval`, the
    /// groups of `groups`.
    fn scan_xml_id_refs_of_element(symbol_table: &SymbolTable, node: &Node, from_module: Option<ModuleKey>, target: &ReferenceTarget, results: &mut Vec<Range<usize>>) {
        let ReferenceTarget::String(target_str) = target else { return };
        let module_dir = from_module.map(|m| symbol_table[m].name.as_str());
        let doc_text = node.document().input_text();
        for attr in node.attributes() {
            XmlAstUtils::for_each_format_xml_id_ref(&attr, doc_text, |inner, range| {
                if Self::xml_id_matches(inner, target_str, module_dir) {
                    results.push(range);
                }
            });
        }
        // `eval="[(4, ref('xml_id'))]"`
        XmlAstUtils::for_each_eval_ref(node, |inner, range| {
            if Self::xml_id_matches(inner, target_str, module_dir) {
                results.push(range);
            }
        });
        // `groups="base.group_user,!module.group"` on any element
        if let Some(attr) = node.attribute_node("groups") {
            XmlAstUtils::for_each_group(&attr, doc_text, |group, range| {
                if Self::xml_id_matches(group, target_str, module_dir) {
                    results.push(range);
                }
            });
        }
    }

    /// Whether the XML id `xml_id`, written in a file of the module `module_dir` (qualified or
    /// not), is `target_str` (qualified).
    fn xml_id_matches(xml_id: &str, target_str: &str, module_dir: Option<&str>) -> bool {
        if xml_id.contains('.') {
            xml_id == target_str
        } else if let Some(dir) = module_dir {
            target_str.len() == dir.len() + 1 + xml_id.len()
                && target_str.as_bytes().get(dir.len()) == Some(&b'.')
                && target_str.starts_with(dir)
                && target_str.ends_with(xml_id)
        } else {
            false
        }
    }

    fn test_attr_as_xml_id(symbol_table: &SymbolTable, attr: &roxmltree::Attribute, from_module: Option<ModuleKey>, target: &ReferenceTarget) -> bool {
        let attr_full = if attr.value().contains(".") {
            attr.value().to_string()
        } else {
            if let Some(module) = from_module {
                format!("{}.{}", symbol_table[module].name, attr.value())
            } else {
                attr.value().to_string()
            }
        };
        if let ReferenceTarget::String(target_str) = target {
            return attr_full == *target_str;
        }
        false
    }

    fn visit_menu_item<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, from_module: Option<ModuleKey>, scope: XmlScope<'a>, results: &mut Vec<Range<usize>>, target: &ReferenceTarget) {
        for attr in node.attributes() {
            // (`groups` is read on any element, in `scan_xml_id_refs_of_element`)
            if matches!(attr.name(), "action" | "id" | "parent")
                && XmlAstReferenceVisitor::test_attr_as_xml_id(session.st(), &attr, from_module, target) {
                    results.push(attr.range_value());
                }
        }
        for child in node.children() {
            XmlAstReferenceVisitor::visit_node(session, &child, from_module, scope, results, target);
        }
    }

    fn visit_template<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, from_module: Option<ModuleKey>, mut scope: XmlScope<'a>, results: &mut Vec<Range<usize>>, target: &ReferenceTarget) {
        scope.in_qweb_template = true;
        for attr in node.attributes() {
            if matches!(attr.name(), "id" | "inherit_id")
                && XmlAstReferenceVisitor::test_attr_as_xml_id(session.st(), &attr, from_module, target) {
                    results.push(attr.range_value());
                }
        }
        for child in node.children() {
            XmlAstReferenceVisitor::visit_node(session, &child, from_module, scope, results, target);
        }
    }
}
