//! Completion in the XML data and views of a module: the field names of `<field name>` (of the
//! record, the view or the subview), the methods of `<button name>`, the models of
//! `<record model>`, `<function model>` and the text of `<field name="model">`, and the XML ids of
//! `ref`, `groups`, `menuitem parent`/`action`, `template inherit_id` and `t-call`.

use lsp_types::{CompletionItem, CompletionList};
use roxmltree::Node;

use crate::constants::OYarn;
use crate::core::file_mgr::FileInfoKey;
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey};
use crate::features::completion::{add_model_attributes, add_model_name_items, add_xml_id_items};
use crate::features::xml_ast_utils::{XmlAstUtils, XmlScope};
use crate::features::xml_repair;
use crate::threads::SessionInfo;
use crate::Sy;

pub struct XmlCompletionFeature;

impl XmlCompletionFeature {
    /// The completion at the position of an XML file of a module, or `None` when the cursor is in
    /// nothing this completes. A file that does not parse (while a tag is being typed) is read after the repair of
    /// `xml_repair`, with the attribute being typed in it.
    pub fn autocomplete(session: &mut SessionInfo, file_symbol: SourceFileKey, file_info: FileInfoKey, line: u32, character: u32) -> Option<CompletionList> {
        if !matches!(file_symbol, SourceFileKey::XmlFile(_)) {
            return None;
        }
        let from_module = session.st().find_module(file_symbol)?;
        let offset = session.file_mgr()[file_info].position_to_offset(line, character, session.sync_odoo.encoding);
        let data = session.file_mgr()[file_info].text_document()?.contents().to_string();
        let mut buffer = String::new();
        let tree = xml_repair::parse(&data, &mut buffer)?;
        let root_scope = XmlScope { module: Some(from_module), ..XmlScope::default() };
        let mut items = vec![];
        // `<field name="par|` or `<field name="par|/>`: the value is not in the tree, it is the one that is being typed
        if let Some(open) = tree.open_values.iter().find(|open| open.value.start <= offset && offset <= open.value.end) {
            let (node, scope) = tree.document.root_element().children()
                .find_map(|child| Self::node_starting_at(session, child, open.element, root_scope))?;
            let typed = data.get(open.value.start..offset)?;
            Self::complete_attribute(session, &mut items, file_symbol, from_module, &node, &scope, &open.name, typed)?;
            return Some(CompletionList { is_incomplete: false, items });
        }
        let (node, scope) = tree.document.root_element().children()
            .find_map(|child| Self::node_at(session, child, offset, root_scope))?;
        if node.is_text() {
            // `<field name="model">res.part|</field>` of a view, `res_model` of an action
            let (Some(_), Some("model" | "res_model")) = (scope.record_model.filter(|m| !m.is_empty()), scope.field_name) else { return None };
            let typed = tree.text.get(node.range().start..offset)?.trim_start();
            if typed.contains(char::is_whitespace) {
                return None;
            }
            add_model_name_items(session, &mut items, file_symbol, typed);
            return Some(CompletionList { is_incomplete: false, items });
        }
        let attr = node.attributes().find(|attr| attr.range_value().start <= offset && offset <= attr.range_value().end)?;
        // a value the repair changed (`&`, `<`) is not the one of the file
        if data.get(attr.range_value()) != tree.text.get(attr.range_value()) {
            return None;
        }
        // the value up to the cursor
        let offsets = XmlAstUtils::attr_value_offsets(&attr, tree.text)?;
        let typed_len = offsets.iter().position(|&o| o >= offset)?;
        let typed = attr.value().get(..typed_len)?;
        Self::complete_attribute(session, &mut items, file_symbol, from_module, &node, &scope, attr.name(), typed)?;
        Some(CompletionList { is_incomplete: false, items })
    }

    /// The items of the attribute `name` of `node`, whose value is typed up to `typed`. `None`: this attribute is not
    /// completed.
    #[allow(clippy::too_many_arguments)]
    fn complete_attribute(session: &mut SessionInfo, items: &mut Vec<CompletionItem>, file_symbol: SourceFileKey, from_module: ModuleKey, node: &Node, scope: &XmlScope, name: &str, typed: &str) -> Option<()> {
        let tag = node.tag_name().name();
        let parent_tag = node.parent_element().map(|parent| parent.tag_name().name());
        match (tag, name) {
            ("record" | "function", "model") => add_model_name_items(session, items, file_symbol, typed),
            ("field", "name") => {
                let model = scope.model_name(session)?;
                Self::add_members(session, items, from_module, &model, typed, true);
            },
            ("button", "name") => {
                if node.attribute("type") == Some("action") {
                    return None;
                }
                let model = scope.model_name(session)?;
                Self::add_members(session, items, from_module, &model, typed, false);
            },
            ("field", "ref") if parent_tag == Some("record") => {
                // the records of the comodel of the field, when it is known; any action is an
                // `ir.actions.actions`, whatever its model
                let comodel = match (scope.model_name(session), node.attribute("name")) {
                    (Some(model), Some(field)) => XmlAstUtils::field_comodel(session, &model, field)
                        .map(|comodel| session.model_mgr()[comodel].name().clone()),
                    _ => None,
                };
                let filter = comodel.filter(|comodel| comodel.as_str() != "ir.actions.actions");
                Self::add_xml_ids(session, items, file_symbol, from_module, typed, filter.as_ref());
            },
            (_, "groups") => Self::add_xml_ids(session, items, file_symbol, from_module, typed, Some(&Sy!("res.groups"))),
            ("menuitem", "parent") => Self::add_xml_ids(session, items, file_symbol, from_module, typed, Some(&Sy!("ir.ui.menu"))),
            ("menuitem", "action") => Self::add_xml_ids(session, items, file_symbol, from_module, typed, None),
            ("template", "inherit_id") => Self::add_xml_ids(session, items, file_symbol, from_module, typed, Some(&Sy!("ir.ui.view"))),
            (_, "t-call") if scope.in_qweb_template && XmlAstUtils::is_static_t_call(typed) =>
                Self::add_xml_ids(session, items, file_symbol, from_module, typed, Some(&Sy!("ir.ui.view"))),
            _ => return None,
        }
        Some(())
    }

    /// The element that starts at `element`, with the scope it is in (the scope of the children of its parent)
    fn node_starting_at<'a, 'input>(session: &mut SessionInfo, node: Node<'a, 'input>, element: usize, scope: XmlScope<'a>) -> Option<(Node<'a, 'input>, XmlScope<'a>)> {
        if !node.is_element() || element < node.range().start || element > node.range().end {
            return None;
        }
        if node.range().start == element {
            return Some((node, scope));
        }
        let child_scope = scope.for_children(session, &node);
        node.children().find_map(|child| Self::node_starting_at(session, child, element, child_scope))
    }

    /// The element whose attribute holds `offset`, or the text node holding it, with the scope
    /// it is in (the scope of the children of its parent).
    fn node_at<'a, 'input>(session: &mut SessionInfo, node: Node<'a, 'input>, offset: usize, scope: XmlScope<'a>) -> Option<(Node<'a, 'input>, XmlScope<'a>)> {
        if offset < node.range().start || offset > node.range().end {
            return None;
        }
        if node.is_text() {
            return Some((node, scope));
        }
        if !node.is_element() {
            return None;
        }
        if node.attributes().any(|attr| attr.range_value().start <= offset && offset <= attr.range_value().end) {
            return Some((node, scope));
        }
        let child_scope = scope.for_children(session, &node);
        node.children().find_map(|child| Self::node_at(session, child, offset, child_scope))
    }

    /// The XML ids `typed` can be completed into (see `add_xml_id_items`), and in XML, where an
    /// id of the module itself needs no module name, its ids starting with `typed`.
    fn add_xml_ids(session: &mut SessionInfo, items: &mut Vec<CompletionItem>, file_symbol: SourceFileKey, from_module: ModuleKey, typed: &str, model_filter: Option<&OYarn>) {
        add_xml_id_items(session, items, file_symbol, typed, model_filter);
        let segment = typed.rsplit(',').next().unwrap_or_default().trim_start().trim_start_matches(['!', '-']);
        if segment.contains('.') {
            return;
        }
        let dir_name = session.st()[from_module].dir_name.clone();
        let qualified = format!("{dir_name}.{segment}");
        for (module_key, local_id, _) in SyncOdoo::get_xml_ids_by_prefix(session, file_symbol, &qualified, model_filter) {
            if module_key != from_module {
                continue;
            }
            items.push(CompletionItem {
                label: local_id.to_string(),
                sort_text: Some(format!("_{local_id}")),
                kind: Some(lsp_types::CompletionItemKind::REFERENCE),
                ..Default::default()
            });
        }
    }

    /// The fields (or the methods) of `model` starting with `typed`.
    fn add_members(session: &mut SessionInfo, items: &mut Vec<CompletionItem>, from_module: ModuleKey, model: &OYarn, typed: &str, fields: bool) {
        let Some(model) = session.model_mgr().get_model_key(model) else { return };
        let main_symbols: Vec<ModelSymbolKey> = session.model_mgr()[model].get_main_symbols(session, Some(from_module)).collect();
        // one main symbol stands for the model: its members are those of all its classes
        if let Some(&main) = main_symbols.first() {
            add_model_attributes(session, items, Some(from_module), main.into(), false, fields, !fields, typed, &None);
        }
    }
}
