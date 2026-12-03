use crate::{
    constants::OYarn, oyarn,
    core::{
        model::{ModelClassesWalker, ModelKey},
        odoo::SyncOdoo,
        symbols::{
            ModuleSymbol,
            storage::SymbolTable, VariableSymbol,
            storage::xml::xml_field_symbol::XmlFieldName,
            symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey, XmlId},
        },
    },
    features::xml_expressions,
    threads::SessionInfo, utils::range_to_text_range,
};
use roxmltree::{Attribute, Node};
use std::ops::Range;

/// Inherited state threaded top-down through the XML walk (replacing a
/// string-keyed context map). Both fields borrow the parsed document, so the
/// scope is `Copy` and each visitor just hands a tweaked copy to its children.
#[derive(Clone, Copy, Default)]
pub struct XmlScope<'a> {
    /// Model the surrounding `<record>`/arch subtree resolves fields against.
    pub record_model: Option<&'a str>,
    /// `name` of the enclosing `<field>` (drives `<field name="model">` text).
    pub field_name: Option<&'a str>,
    /// For an `ir.ui.view` record, the model its arch targets (captured from the
    /// record's `<field name="model">`). Applied to the `<field name="arch">` subtree.
    pub view_target_model: Option<&'a str>,
    /// Inside the subview of a relational `<field>` (`<field name="line_ids"><list>...`): the comodel of
    /// that field, which the subview is built on, or `Some(None)` when it is unknown (nothing resolves).
    pub subview_model: Option<Option<ModelKey>>,
    /// Inside a server QWeb `<template>`, whose `t-call` values are XML ids of other templates.
    pub in_qweb_template: bool,
    /// Inside the arch of a view, whose expressions (modifiers, domains, xpaths) name fields.
    pub in_view_arch: bool,
    /// The module of the file: its XML ids are named without a prefix (`inherit_id`).
    pub module: Option<ModuleKey>,
}

/// Elements that make the children of a `<field>` an embedded view of the field's comodel.
pub const SUBVIEW_TAGS: &[&str] = &["list", "tree", "form", "kanban", "graph", "pivot", "calendar", "gantt", "activity", "map", "cohort", "hierarchy", "search"];

impl<'a> XmlScope<'a> {
    /// The model the fields and buttons of this scope belong to.
    pub fn model_name(&self, session: &SessionInfo) -> Option<OYarn> {
        match self.subview_model {
            Some(Some(model)) => Some(session.model_mgr()[model].name().clone()),
            Some(None) => None,
            None => self.record_model.filter(|m| !m.is_empty()).map(|m| oyarn!("{}", m)),
        }
    }

    /// The scope of the children of the element `node`, as the visitors build it: the model of a
    /// `<record>`, the target model of the arch of a view, the comodel of a subview, a QWeb template.
    pub fn for_children(mut self, session: &mut SessionInfo, node: &Node<'a, '_>) -> Self {
        match node.tag_name().name() {
            "record" => {
                if let Some(model) = node.attribute("model") {
                    self.record_model = Some(model);
                    self.subview_model = None;
                }
                if self.record_model == Some("ir.ui.view") {
                    self.view_target_model = XmlAstUtils::view_target_model(node);
                }
            },
            "field" => {
                let mut child_scope = self;
                if let Some(name) = node.attribute("name") {
                    child_scope.field_name = Some(name);
                }
                if node.attribute("name") == Some("arch") {
                    child_scope.in_view_arch = true;
                    child_scope.enter_arch();
                }
                return child_scope.for_field_children(session, node);
            },
            "template" => self.in_qweb_template = true,
            _ => return self.for_view_children(session, node),
        }
        self
    }

    /// Enter the arch of a view record: on its target model, on an unknown one when the view names none.
    pub fn enter_arch(&mut self) {
        if let Some(target) = self.view_target_model {
            self.record_model = Some(target);
            self.subview_model = None;
        } else if self.record_model == Some("ir.ui.view") {
            self.subview_model = Some(None);
        }
    }

    /// The scope of the children of an element of a view that are on another model than it: what an `<xpath>` puts
    /// beside or inside the element it selects is on the model of that element (a subview: the comodel of its field),
    /// and the children of `<groupby name="field">` are on the comodel of the field. A model the server cannot tell
    /// is unknown: nothing resolves there.
    pub fn for_view_children(mut self, session: &mut SessionInfo, node: &Node) -> Self {
        if !self.in_view_arch {
            return self;
        }
        let Some(model) = self.model_name(session) else { return self };
        match node.tag_name().name() {
            // `<list position="inside">` of an extension of a form: of a subview
            tag if SUBVIEW_TAGS.contains(&tag) && node.has_attribute("position") => {
                let is_root = match XmlAstUtils::view_root_tag(session, node, self.module).as_deref() {
                    Some(root) => root == tag || (matches!(root, "list" | "tree") && matches!(tag, "list" | "tree")),
                    None => tag == "form",
                };
                if !is_root {
                    self.subview_model = Some(None);
                }
            },
            "xpath" => if let Some(expr) = node.attribute("expr") {
                let root = XmlAstUtils::view_root_tag(session, node, self.module);
                let target = crate::features::xml_expressions::walk_xpath(session, expr, None, &model, root.as_deref()).target_model;
                if target.as_ref() != Some(&model) {
                    self.subview_model = Some(target.and_then(|target| session.model_mgr().get_model_key(&target)));
                }
            },
            "groupby" => if let Some(field) = node.attribute("name") {
                self.subview_model = Some(XmlAstUtils::field_comodel(session, &model, field));
            },
            _ => {},
        }
        self
    }

    /// The scope of the children of `<field>` `node`: when they hold a subview, the comodel of the field
    /// (Odoo builds the subview on `self.env[field.comodel_name]`, `ir_ui_view.py`).
    pub fn for_field_children(mut self, session: &mut SessionInfo, node: &Node) -> Self {
        // `<field name="x" position="after">` of an extension: what it holds is where the field is, in a subview when
        // the model of the view has no such field
        if self.in_view_arch && node.has_attribute("position")
            && let (Some(model), Some(name)) = (self.model_name(session), node.attribute("name"))
            && XmlAstUtils::resolve_member_on_model(session, &model, name, None, false).is_empty() {
                self.subview_model = Some(None);
                return self;
            }
        // the arch of a view record holds the view itself, not a subview
        if node.attribute("name") == Some("arch") || node.attribute("type") == Some("xml")
            || !node.children().any(|c| c.is_element() && SUBVIEW_TAGS.contains(&c.tag_name().name())) {
            return self;
        }
        let comodel = match (self.model_name(session), node.attribute("name")) {
            (Some(model), Some(field)) => XmlAstUtils::field_comodel(session, &model, field),
            _ => None,
        };
        self.subview_model = Some(comodel);
        self
    }
}

pub struct XmlAstUtils {}

impl XmlAstUtils {

    pub fn get_symbols(session: &mut SessionInfo, file_symbol: SourceFileKey, root: roxmltree::Node, offset: usize, on_dep_only: bool) -> (Vec<SymbolKey>, Option<Range<usize>>) {
        let mut results = (vec![], None);
        let from_module = session.sync_odoo.symbol_table.find_module(file_symbol);
        for node in root.children() {
            XmlAstUtils::visit_node(session, &node, offset, from_module, XmlScope { module: from_module, ..XmlScope::default() }, &mut results, on_dep_only);
        }
        results
    }

    fn visit_node<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, offset: usize, from_module: Option<ModuleKey>, scope: XmlScope<'a>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        if node.range().start > offset {
            return;
        }
        if node.is_element() {
            XmlAstUtils::scan_format_xml_id_under_cursor(session, node, offset, from_module, results, on_dep_only);
            if scope.in_qweb_template {
                XmlAstUtils::scan_t_call_under_cursor(session, node, offset, from_module, results, on_dep_only);
            }
            XmlAstUtils::scan_eval_ref_under_cursor(session, node, offset, from_module, results, on_dep_only);
            XmlAstUtils::scan_group_under_cursor(session, node, offset, from_module, results, on_dep_only);
            if scope.in_view_arch && node.attributes().any(|attr| attr.range_value().start <= offset && offset <= attr.range_value().end) {
                let mentions = xml_expressions::element_mentions(session, node, &scope, None);
                XmlAstUtils::add_mention_result(session, &mentions, offset, from_module, results, on_dep_only);
            }
            match node.tag_name().name()  {
                "record" => {
                    XmlAstUtils::visit_record(session, node, offset, from_module, scope, results, on_dep_only);
                }
                "field" => {
                    XmlAstUtils::visit_field(session, node, offset, from_module, scope, results, on_dep_only);
                },
                "menuitem" => {
                    XmlAstUtils::visit_menu_item(session, node, offset, from_module, scope, results, on_dep_only);
                },
                "template" => {
                    XmlAstUtils::visit_template(session, node, offset, from_module, scope, results, on_dep_only);
                }
                "button" => {
                    XmlAstUtils::visit_button(session, node, offset, from_module, scope, results, on_dep_only);
                }
                "function" => {
                    // `<function model="x" name="method">`: the model whose method is called
                    if let Some(attr) = node.attribute_node("model")
                        && attr.range_value().start <= offset && attr.range_value().end >= offset
                        && let Some(model) = session.model_mgr().get_model_key(attr.value())
                    {
                        let from_module = if on_dep_only { from_module } else { None };
                        results.0.extend(session.model_mgr()[model].get_model_symbols(session.st(), from_module).map(SymbolKey::from));
                        results.1 = Some(attr.range_value());
                    }
                    for child in node.children() {
                        XmlAstUtils::visit_node(session, &child, offset, from_module, scope, results, on_dep_only);
                    }
                }
                _ => {
                    let child_scope = scope.for_view_children(session, node);
                    for child in node.children() {
                        XmlAstUtils::visit_node(session, &child, offset, from_module, child_scope, results, on_dep_only);
                    }
                }
            }
        } else if node.is_text() {
            XmlAstUtils::visit_text(session, node, offset, from_module, scope, results, on_dep_only);
        }
    }

    fn visit_button<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, offset: usize, from_module: Option<ModuleKey>, scope: XmlScope<'a>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        // Implicit `type` is `object` in views; only `type="action"` puts us in
        // the xml-id case (handled by scan_format_xml_id_under_cursor).
        let is_action_type = node.attribute("type") == Some("action");
        let attr_at_offset = node.attributes().find(|attr| attr.range_value().start <= offset && attr.range_value().end >= offset);
        if let Some(attr) = attr_at_offset
            && attr.name() == "name" && !is_action_type
            && let Some(model_name) = scope.model_name(session)
        {
            let found = XmlAstUtils::resolve_member_on_model(session, &model_name, attr.value(), from_module, on_dep_only);
            if !found.is_empty() {
                results.0.extend(found);
                results.1 = Some(attr.range_value());
            }
        }
        for child in node.children() {
            XmlAstUtils::visit_node(session, &child, offset, from_module, scope, results, on_dep_only);
        }
    }

    /// Find a member named `name` on every class registered for `model_name`,
    /// honoring `_inherit` chains, then the fields given by `_inherits` if the
    /// model does not have it. Returns the concrete Variable/Function
    /// symbols. Drives goto-def / hover for `<field name="X"/>` and
    /// `<button name="X"/>` resolution.
    /// The comodel of relational field `field_name` of `model_name`, if known.
    pub fn field_comodel(session: &mut SessionInfo, model_name: &str, field_name: &str) -> Option<ModelKey> {
        for symbol in XmlAstUtils::resolve_member_on_model(session, model_name, field_name, None, false) {
            let SymbolKey::Variable(field) = symbol else { continue };
            for model_symbol in VariableSymbol::get_relational_model(field, session, None) {
                let name = match model_symbol {
                    ModelSymbolKey::Class(class) => session.st()[class]._model.as_ref().map(|m| m.name.clone()),
                    ModelSymbolKey::XmlRecord(_) => None,
                };
                if let Some(model) = name.and_then(|name| session.model_mgr().get_model_key(&name)) {
                    return Some(model);
                }
            }
        }
        None
    }

    pub(crate) fn resolve_member_on_model(session: &mut SessionInfo, model_name: &str, member_name: &str, from_module: Option<ModuleKey>, on_dep_only: bool) -> Vec<SymbolKey> {
        let mut out = Vec::new();
        let Some(model) = session.model_mgr().get_model_key(model_name) else { return out };
        let from_module = if on_dep_only { from_module } else { None };
        for xml_record_key in session.model_mgr()[model].get_xml_model_field_symbols(session.st(), from_module) {
            let field_name = session.st()[xml_record_key].get_field_text(XmlFieldName::Name, session.st());
            if field_name.as_deref() == Some(member_name) {
                out.push(xml_record_key.into());
            }
        }
        let mut walker = ModelClassesWalker::new(model);
        while let Some((classes, through_inherits)) = walker.next_model(session, from_module) {
            // a member of the model hides the ones given by `_inherits`
            if through_inherits && !out.is_empty() {
                break;
            }
            for (class_key, _) in classes {
                let content = session.st().get_content_symbol(class_key.into(), member_name, u32::MAX);
                for symbol in content.symbols {
                    //only fields are visible on inherits, not methods
                    if !through_inherits || SymbolTable::is_field(session, symbol) {
                        out.push(symbol);
                    }
                }
            }
        }
        out
    }

    fn visit_record<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, offset: usize, from_module: Option<ModuleKey>, mut scope: XmlScope<'a>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        for attr in node.attributes() {
            if attr.name() == "model" {
                scope.record_model = Some(attr.value());
                scope.subview_model = None;
                if attr.range_value().start <= offset && attr.range_value().end >= offset
                    && let Some(model) = session.model_mgr().get_model_key(attr.value())
                {
                    let from_module = match on_dep_only {
                        true => from_module,
                        false => None,
                    };
                    results.0.extend(
                        session.model_mgr()[model].get_model_symbols(session.st(), from_module).map(SymbolKey::from)
                        );
                    results.1 = Some(attr.range_value());
                }
            } else if attr.name() == "id"
                && attr.range_value().start <= offset && attr.range_value().end >= offset
            {
                XmlAstUtils::add_xml_id_result(session, attr.value(), from_module.unwrap().into(), attr.range_value(), results, on_dep_only);
                results.1 = Some(attr.range_value());
            }
        }
        if scope.record_model == Some("ir.ui.view") {
            scope.view_target_model = XmlAstUtils::view_target_model(node);
        }
        for child in node.children() {
            XmlAstUtils::visit_node(session, &child, offset, from_module, scope, results, on_dep_only);
        }
    }

    fn visit_field<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, offset: usize, from_module: Option<ModuleKey>, scope: XmlScope<'a>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let mut child_scope = scope;
        for attr in node.attributes() {
            if attr.name() == "name" {
                child_scope.field_name = Some(attr.value());
                if attr.range_value().start <= offset && attr.range_value().end >= offset
                    && let Some(model_name) = scope.model_name(session)
                {
                    let found = XmlAstUtils::resolve_member_on_model(session, &model_name, attr.value(), from_module, on_dep_only);
                    if !found.is_empty() {
                        results.0.extend(found);
                        results.1 = Some(attr.range_value());
                    }
                }
            } else if attr.name() == "ref"
                && attr.range_value().start <= offset && attr.range_value().end >= offset {
                    XmlAstUtils::add_xml_id_result(session, attr.value(), from_module.unwrap().into(), attr.range_value(), results, on_dep_only);
                    results.1 = Some(attr.range_value());
                }
        }
        // Inside a view's `<field name="arch">`, sub-elements resolve against the
        // view's target model (captured at the ir.ui.view record), not the
        // surrounding ir.ui.view itself.
        if node.attribute("name") == Some("arch") {
            child_scope.in_view_arch = true;
            child_scope.enter_arch();
        }
        let child_scope = child_scope.for_field_children(session, node);
        for child in node.children() {
            XmlAstUtils::visit_node(session, &child, offset, from_module, child_scope, results, on_dep_only);
        }
    }

    fn visit_text(session: &mut SessionInfo, node: &Node, offset: usize, from_module: Option<ModuleKey>, scope: XmlScope, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        if node.range().start <= offset && node.range().end >= offset {
            let (Some(_model), Some(field)) = (
                scope.record_model.filter(|m| !m.is_empty()),
                scope.field_name.filter(|f| !f.is_empty()),
            ) else {
                return;
            };
            if field == "model" || field == "res_model" { //do not check model, let's assume it will contains a model name
                XmlAstUtils::add_model_result(session, node, from_module, results, on_dep_only);
            }
            // the domain of an action
            let mentions = xml_expressions::text_mentions(session, node, &scope, None);
            XmlAstUtils::add_mention_result(session, &mentions, offset, from_module, results, on_dep_only);
        }
    }

    fn visit_menu_item<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, offset: usize, from_module: Option<ModuleKey>, scope: XmlScope<'a>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let attr_at_offset = node.attributes().find(|attr| attr.range_value().start <= offset && attr.range_value().end >= offset);
        if let Some(attr) = attr_at_offset
            && matches!(attr.name(), "id" | "parent" | "action")
        {
            XmlAstUtils::add_xml_id_result(session, attr.value(), from_module.unwrap().into(), attr.range_value(), results, on_dep_only);
            results.1 = Some(attr.range_value());
        }
        for child in node.children() {
            XmlAstUtils::visit_node(session, &child, offset, from_module, scope, results, on_dep_only);
        }
    }

    fn visit_template<'a>(session: &mut SessionInfo<'_>, node: &Node<'a, '_>, offset: usize, from_module: Option<ModuleKey>, mut scope: XmlScope<'a>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let attr_at_offset = node.attributes().find(|attr| attr.range_value().start <= offset && attr.range_value().end >= offset);
        if let Some(attr) = attr_at_offset
            && matches!(attr.name(), "id" | "inherit_id")
        {
            XmlAstUtils::add_xml_id_result(session, attr.value(), from_module.unwrap().into(), attr.range_value(), results, on_dep_only);
            results.1 = Some(attr.range_value());
        }
        scope.in_qweb_template = true;
        for child in node.children() {
            XmlAstUtils::visit_node(session, &child, offset, from_module, scope, results, on_dep_only);
        }
    }

    /// The `t-call` of an element of a server QWeb `<template>`: the XML id of the template it
    /// renders. A dynamic value (`{{ … }}`) names no template.
    fn scan_t_call_under_cursor(session: &mut SessionInfo, node: &Node, offset: usize, from_module: Option<ModuleKey>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let Some(file_module) = from_module else { return };
        if let Some(attr) = node.attribute_node("t-call")
            && attr.range_value().start <= offset && offset <= attr.range_value().end
            && XmlAstUtils::is_static_t_call(attr.value())
        {
            XmlAstUtils::add_xml_id_result(session, attr.value(), file_module.into(), attr.range_value(), results, on_dep_only);
            results.1 = Some(attr.range_value());
        }
    }

    /// The `ref('xml_id')` of an `eval` attribute under the cursor: the XML id it names.
    fn scan_eval_ref_under_cursor(session: &mut SessionInfo, node: &Node, offset: usize, from_module: Option<ModuleKey>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let Some(file_module) = from_module else { return };
        if !node.attribute_node("eval").is_some_and(|attr| attr.range_value().start <= offset && offset <= attr.range_value().end) {
            return;
        }
        let mut hit = None;
        XmlAstUtils::for_each_eval_ref(node, |xml_id, range| {
            if range.start <= offset && offset <= range.end {
                hit = Some((xml_id.to_string(), range));
            }
        });
        if let Some((xml_id, range)) = hit {
            XmlAstUtils::add_xml_id_result(session, &xml_id, file_module.into(), range.clone(), results, on_dep_only);
            results.1 = Some(range);
        }
    }

    /// The field (or method) of the segment of a mention under the cursor.
    fn add_mention_result(session: &mut SessionInfo, mentions: &[xml_expressions::FieldMention], offset: usize, from_module: Option<ModuleKey>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let from_module = if on_dep_only { from_module } else { None };
        for mention in mentions {
            let Some(index) = mention.segments.iter().position(|(_, range)| range.start <= offset && offset <= range.end) else { continue };
            let resolved = xml_expressions::resolve_mention(session, mention, index, from_module);
            if let Some((_, symbols)) = resolved.get(index).filter(|(_, symbols)| !symbols.is_empty()) {
                results.0.extend(symbols.iter().copied());
                results.1 = Some(mention.segments[index].1.clone());
            }
            return;
        }
    }

    /// The group under the cursor in a `groups` attribute, on any element: the XML id it names.
    fn scan_group_under_cursor(session: &mut SessionInfo, node: &Node, offset: usize, from_module: Option<ModuleKey>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let Some(file_module) = from_module else { return };
        let Some(attr) = node.attribute_node("groups") else { return };
        if offset < attr.range_value().start || offset > attr.range_value().end {
            return;
        }
        let mut hit = None;
        XmlAstUtils::for_each_group(&attr, node.document().input_text(), |group, range| {
            if range.start <= offset && offset <= range.end {
                hit = Some((group.to_string(), range));
            }
        });
        if let Some((group, range)) = hit {
            XmlAstUtils::add_xml_id_result(session, &group, file_module.into(), range.clone(), results, on_dep_only);
            results.1 = Some(range);
        }
    }

    /// For each group of the `groups` attribute `attr` (XML ids of `res.groups` separated by
    /// commas, each may be negated by `!` in a view, or removed by `-` on a menu), invoke `f` with
    /// the XML id and its range in the file.
    pub fn for_each_group(attr: &Attribute, doc_text: &str, mut f: impl FnMut(&str, Range<usize>)) {
        let Some(offsets) = XmlAstUtils::attr_value_offsets(attr, doc_text) else { return };
        let value = attr.value();
        let mut start = 0;
        for part in value.split(',') {
            let skipped = part.len() - part.trim_start_matches(|c: char| c.is_whitespace() || c == '!' || c == '-').len();
            let group = part[skipped..].trim_end();
            if !group.is_empty() {
                let group_start = start + skipped;
                f(group, offsets[group_start]..offsets[group_start + group.len()]);
            }
            start += part.len() + 1;
        }
    }

    /// For each `ref('xml_id')` call of the `eval` attribute of a `<field>`, `<value>` or
    /// `<function>` (the `ref` of the evaluation context of Odoo's `convert.py`), invoke `f` with
    /// the XML id and its range in the file, quotes excluded. A string with a prefix, escapes or
    /// several parts is skipped, as is an `eval` that does not parse.
    pub fn for_each_eval_ref(node: &Node, mut f: impl FnMut(&str, Range<usize>)) {
        use ruff_python_ast::visitor::{self, Visitor};
        use ruff_text_size::Ranged;
        if !matches!(node.tag_name().name(), "field" | "value" | "function") {
            return;
        }
        let Some(attr) = node.attribute_node("eval") else { return };
        let value = attr.value();
        if !value.contains("ref") {
            return;
        }
        let Some(offsets) = XmlAstUtils::attr_value_offsets(&attr, node.document().input_text()) else { return };
        let Some(xml_expressions::Parsed { expr, value, offsets }) = xml_expressions::parse(value, &offsets) else { return };
        struct Refs(Vec<Range<usize>>);
        impl<'a> Visitor<'a> for Refs {
            fn visit_expr(&mut self, expr: &'a ruff_python_ast::Expr) {
                if let ruff_python_ast::Expr::Call(call) = expr
                    && matches!(&*call.func, ruff_python_ast::Expr::Name(n) if n.id == "ref")
                    && let Some(ruff_python_ast::Expr::StringLiteral(id)) = call.arguments.args.first() {
                        self.0.push(id.range().start().to_usize()..id.range().end().to_usize());
                    }
                visitor::walk_expr(self, expr);
            }
        }
        let mut refs = Refs(vec![]);
        refs.visit_expr(&expr);
        for literal in refs.0 {
            // a plain one-part string: `'id'` or `"id"`, the id without quote nor escape
            let Some(text) = value.get(literal.clone()) else { continue };
            let bytes = text.as_bytes();
            if bytes.len() < 3 || !matches!(bytes[0], b'\'' | b'"') || bytes[bytes.len() - 1] != bytes[0] {
                continue;
            }
            let inner = literal.start + 1..literal.end - 1;
            let inner_text = &value[inner.clone()];
            if inner_text.contains(['\\', '\'', '"']) {
                continue;
            }
            f(inner_text, offsets[inner.start]..offsets[inner.end]);
        }
    }

    /// The offset in the file of each byte of the value of `attr` as roxmltree decoded it, and of
    /// its end: an entity or a character reference (`&gt;`) is one character of the value, several
    /// of the file. `None` when the text of the file does not decode to the value.
    pub fn attr_value_offsets(attr: &Attribute, doc_text: &str) -> Option<Vec<usize>> {
        let raw_range = attr.range_value();
        let raw = doc_text.get(raw_range.clone())?;
        let mut decoded = String::with_capacity(raw.len());
        let mut offsets = Vec::with_capacity(raw.len() + 1);
        let mut index = 0;
        while index < raw.len() {
            let rest = &raw[index..];
            let (character, raw_len) = if let Some(entity) = rest.strip_prefix('&') {
                let end = entity.find(';')?;
                let name = &entity[..end];
                let character = match name {
                    "lt" => '<',
                    "gt" => '>',
                    "amp" => '&',
                    "quot" => '"',
                    "apos" => '\'',
                    _ => {
                        let code = match name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                            Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                            None => name.strip_prefix('#')?.parse().ok()?,
                        };
                        char::from_u32(code)?
                    }
                };
                (character, end + 2)
            } else if rest.starts_with("\r\n") {
                // the end of line is normalized to `\n`, then to a space in an attribute value
                (' ', 2)
            } else {
                let character = rest.chars().next()?;
                let normalized = if matches!(character, '\n' | '\t' | '\r') { ' ' } else { character };
                (normalized, character.len_utf8())
            };
            for _ in 0..character.len_utf8() {
                offsets.push(raw_range.start + index);
            }
            decoded.push(character);
            index += raw_len;
        }
        offsets.push(raw_range.end);
        (decoded == attr.value()).then_some(offsets)
    }

    /// Whether a `t-call` value is a template XML id, not an expression (`{{ … }}`, `#{ … }`).
    pub fn is_static_t_call(value: &str) -> bool {
        !value.is_empty() && !value.contains("{{") && !value.contains("#{")
    }

    fn scan_format_xml_id_under_cursor(session: &mut SessionInfo, node: &Node, offset: usize, from_module: Option<ModuleKey>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let Some(file_module) = from_module else { return };
        let doc_text = node.document().input_text();
        for attr in node.attributes() {
            let attr_range = attr.range_value();
            if offset < attr_range.start || offset > attr_range.end { continue; }
            let mut hit: Option<(String, Range<usize>)> = None;
            XmlAstUtils::for_each_format_xml_id_ref(&attr, doc_text, |inner, range| {
                if hit.is_some() { return; }
                if range.start <= offset && offset <= range.end {
                    hit = Some((inner.to_string(), range));
                }
            });
            if let Some((inner, range)) = hit {
                XmlAstUtils::add_xml_id_result(session, &inner, file_module.into(), range.clone(), results, on_dep_only);
                results.1 = Some(range);
                return;
            }
        }
    }

    /// For each `%(xml_id)d|s|i` format-string reference in `attr`'s value, invoke
    /// `f` with the inner xml-id and its absolute byte range (excluding the
    /// `%(` and `)X` wrapper). Used for `<button name="%(...)d">` style action refs.
    ///
    /// Scans `doc_text` (the raw source) rather than the entity-decoded
    /// `attr.value()`, so offsets stay aligned with `range_value()` even when
    /// the attribute contains an entity like `&amp;`.
    pub fn for_each_format_xml_id_ref(attr: &Attribute, doc_text: &str, mut f: impl FnMut(&str, Range<usize>)) {
        let attr_range = attr.range_value();
        let attr_start = attr_range.start;
        let value = &doc_text[attr_range];
        let bytes = value.as_bytes();
        let mut i = 0;
        while i + 3 < bytes.len() {
            if bytes[i] == b'%' && bytes[i + 1] == b'('
                && let Some(close_off) = bytes[i + 2..].iter().position(|&b| b == b')')
            {
                let inner_start = i + 2;
                let inner_end = i + 2 + close_off;
                let after = inner_end + 1;
                if after < bytes.len() && matches!(bytes[after], b'd' | b's' | b'i') {
                    f(&value[inner_start..inner_end], attr_start + inner_start..attr_start + inner_end);
                    i = after + 1;
                    continue;
                }
            }
            i += 1;
        }
    }

    /// The root element of the view the element `node` of an arch is in (`form`, `list`...): of the view itself, or of
    /// the view it extends (`inherit_id`), looked up in the document, then among the records of the modules. `None`
    /// when it is not found.
    pub fn view_root_tag(session: &mut SessionInfo, node: &Node, module: Option<ModuleKey>) -> Option<String> {
        let arch = node.ancestors().find(|ancestor| ancestor.has_tag_name("field") && ancestor.attribute("name") == Some("arch"))?;
        XmlAstUtils::record_root_tag(session, &arch.parent()?, module, 0)
    }

    fn record_root_tag(session: &mut SessionInfo, record: &Node, module: Option<ModuleKey>, depth: u32) -> Option<String> {
        let field = |name: &str| record.children().find(|child| child.has_tag_name("field") && child.attribute("name") == Some(name));
        let root = field("arch")?.children().find(|child| child.is_element())?;
        let Some(inherit) = field("inherit_id").and_then(|field| field.attribute("ref")) else {
            let tag = root.tag_name().name();
            return SUBVIEW_TAGS.contains(&tag).then(|| tag.to_string());
        };
        if depth > 8 {
            return None;
        }
        let (base_module, id) = match inherit.split_once('.') {
            Some((name, id)) => (session.sync_odoo.modules.get(name).and_then(|m| m.upgrade(session.st())), id),
            None => (module, inherit),
        };
        if base_module == module
            && let Some(base) = record.document().descendants().find(|n| n.has_tag_name("record") && n.attribute("id") == Some(id)) {
                return XmlAstUtils::record_root_tag(session, &base, module, depth + 1);
            }
        // the record of another file: read where it is declared
        let base_module = base_module?;
        let base = ModuleSymbol::get_xml_id(session.st(), base_module, id)?.iter_valid(session.st()).find_map(|xml_id| match xml_id {
            XmlId::XmlRecord(record) => Some(record),
            _ => None,
        })?;
        let path = session.st().file_path(session.st().get_file(base.into())?).to_string();
        let text = session.file_mgr().get_file_info(&path)
            .and_then(|info| session.file_mgr()[info].text_document().map(|document| document.contents().to_string()))
            .or_else(|| std::fs::read_to_string(&path).ok())?;
        let range = session.st()[base].range;
        let document = roxmltree::Document::parse(text.get(range.start().to_usize()..range.end().to_usize())?).ok()?;
        XmlAstUtils::record_root_tag(session, &document.root_element(), Some(base_module), depth + 1)
    }

    /// For an `ir.ui.view` record, the model its arch targets, read from the
    /// record's direct `<field name="model">…</field>` child.
    pub fn view_target_model<'a>(record: &Node<'a, '_>) -> Option<&'a str> {
        for child in record.children() {
            if child.is_element()
                && child.tag_name().name() == "field"
                && child.attribute("name") == Some("model")
                && let Some(text) = child.text()
            {
                let model = text.trim();
                if !model.is_empty() {
                    return Some(model);
                }
            }
        }
        None
    }

    fn add_model_result(session: &mut SessionInfo, node: &Node, from_module: Option<ModuleKey>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        if let Some(model) = session.model_mgr().get_model_key(node.text().unwrap()) {
            let from_module = match on_dep_only {
                true => from_module,
                false => None,
            };
            results.0.extend(
                session.model_mgr()[model].get_model_symbols(session.st(), from_module).map(SymbolKey::from)
            );
            results.1 = Some(node.range());
        }
    }

    fn add_xml_id_result(session: &mut SessionInfo, xml_id: &str, file_symbol: SourceFileKey, range: Range<usize>, results: &mut (Vec<SymbolKey>, Option<Range<usize>>), on_dep_only: bool) {
        let xml_ids = SyncOdoo::get_xml_ids(session, file_symbol, xml_id, range_to_text_range(range), &mut vec![]);

        for xml_id in xml_ids.iter_valid(session.st()) {
            if on_dep_only
                && let Some(module) = session.st().find_module(xml_id)
                    && !ModuleSymbol::is_in_deps(
                        session.st(),
                        session.st().find_module(file_symbol).unwrap(),
                        &session.st()[module].name,
                    ) {
                        continue;
                    }
            match xml_id {
                XmlId::XmlRecord(key) => results.0.push(key.into()),
                XmlId::PythonClass(key) => results.0.push(key.into()),
                XmlId::XmlMenuItem(key) => results.0.push(key.into()),
                XmlId::XmlTemplate(key) => results.0.push(key.into()),
                XmlId::XmlAsset(key) => results.0.push(key.into()),
                // a `<delete>` removes a record, it does not declare it
                XmlId::XmlDelete(_) => {},
            }
        }
    }

    /**
     * Clear invalid weak values from js_templates for this template name.
     * Return true if there is still valid values after the cleanup
     */
    pub fn ensure_js_template_validity(session: &mut SessionInfo, t_name: &str) -> bool {
        let Some(templates) = session.sync_odoo.js_templates.get(t_name) else {
            return false;
        };
        if templates.is_empty(&session.sync_odoo.symbol_table) {
            session.sync_odoo.js_templates.remove(t_name);
            return false;
        }
        true
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ids of `ref()` in an `eval`, at their place in the file even after entities and
    /// multi-byte characters; a string with an escape is skipped.
    #[test]
    fn for_each_eval_ref_maps_ids_to_the_file() {
        let xml = "<field name=\"x\" eval=\"[(4, ref(&quot;mod.a&quot;)), '\u{1F600}', ref('b'), ref('c\\x41'), other('d')]\"/>";
        let doc = roxmltree::Document::parse(xml).unwrap();
        let mut hits = vec![];
        XmlAstUtils::for_each_eval_ref(&doc.root_element(), |id, range| hits.push((id.to_string(), xml[range].to_string())));
        assert_eq!(hits, vec![("mod.a".to_string(), "mod.a".to_string()), ("b".to_string(), "b".to_string())]);
    }

    /// Entity + multi-byte char before a `%(...)d` ref used to land mid-character.
    #[test]
    fn for_each_format_xml_id_ref_handles_entities_and_multibyte_chars() {
        let xml = "<button name=\"&lt;\u{1F600}%(module.action_x)d\" type=\"action\"/>";
        let doc = roxmltree::Document::parse(xml).unwrap();
        let node = doc.root_element();
        let attr = node.attributes().next().unwrap();

        let mut hits = vec![];
        XmlAstUtils::for_each_format_xml_id_ref(&attr, xml, |inner, range| {
            hits.push((inner.to_string(), range));
        });

        assert_eq!(hits.len(), 1);
        let (inner, range) = &hits[0];
        assert_eq!(inner, "module.action_x");
        assert!(xml.is_char_boundary(range.start), "range start {} is not a char boundary", range.start);
        assert!(xml.is_char_boundary(range.end), "range end {} is not a char boundary", range.end);
        assert_eq!(&xml[range.clone()], "module.action_x");
    }
}
