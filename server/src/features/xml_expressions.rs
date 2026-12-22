//! The fields named in the expressions of the views and the actions: `xpath expr` steps
//! (`//field[@name='x']`), the modifiers (`invisible`, `readonly`, `required`), the domains (the
//! paths of their leaves on the comodel of a `<field>`, on the model of a `<filter>`, on the
//! `res_model` of an action) and the `context` of a field, a button or a filter (`group_by`).
//! What is not sure to be a field of a known model is skipped: definition and references may miss
//! one, never point at another.

use std::ops::Range;

use roxmltree::{Attribute, Node};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, ExprContext, ExprStringLiteral};

use crate::constants::{OYarn, SymType};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::symbols::ModuleSymbol;
use crate::core::symbols::storage::xml::xml_field_symbol::XmlFieldName;
use crate::core::symbols::symbol_keys::{ModuleKey, SymbolKey, XmlId};
use crate::features::ast_utils::AstUtils;
use crate::features::features_utils::{DEFAULT_PREFIX, default_field, domain_leaves, values_keys};
use crate::features::xml_ast_utils::{SUBVIEW_TAGS, XmlAstUtils, XmlScope};
use crate::oyarn;
use crate::threads::SessionInfo;

/// A field path (or a method) named in an expression, with the model its first segment is on and
/// the range in the file of each segment.
#[derive(Clone)]
pub struct FieldMention {
    pub model: OYarn,
    pub segments: Vec<(String, Range<usize>)>,
    /// `//button[@name='x']`: a method of the model, not a field
    pub method: bool,
    /// The length of what is written before the first segment and is of the same word: `default_`, in a context
    pub lead: usize,
}

impl FieldMention {
    /// The mention of one name.
    fn single(model: &OYarn, name: impl Into<String>, range: Range<usize>, method: bool) -> Self {
        Self {
            model: model.clone(),
            segments: vec![(name.into(), range)],
            method,
            lead: 0,
        }
    }
}

fn is_name_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Whether `name` can be that of a field or of a method.
fn is_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(is_name_char)
}

/// A step of an xpath: its tag, and its predicates.
pub(crate) fn split_step(step: &str) -> (&str, &str) {
    step.split_at(step.find('[').unwrap_or(step.len()))
}

/// The names of the evaluation context of the view modifiers and domains that are not fields.
const CONTEXT_NAMES: &[&str] = &[
    "context",
    "uid",
    "parent",
    "today",
    "now",
    "current_date",
    "time",
    "datetime",
    "relativedelta",
    "context_today",
    "current_company_id",
    "allowed_company_ids",
    "active_id",
    "active_ids",
    "active_model",
];

/// The mentions of the attributes of the element `node` of a view arch, in `scope` (that of the
/// children of its parent). With `name_hint`, only the attributes spelling it are read.
pub fn element_mentions(
    session: &mut SessionInfo,
    node: &Node,
    scope: &XmlScope,
    name_hint: Option<&[String]>,
) -> Vec<FieldMention> {
    let mut mentions = vec![];
    if !scope.in_view_arch || !node.is_element() {
        return mentions;
    }
    // what an extension selects in a subview is on the model of the subview
    let scope = &scope.located(session, node);
    let spelled =
        |attr: &Attribute| name_hint.is_none_or(|names| names.iter().any(|name| attr.value().contains(name.as_str())));
    if !node.attributes().any(|attr| spelled(&attr)) {
        return mentions;
    }
    let Some(model) = scope.model_name(session) else {
        return mentions;
    };
    let doc_text = node.document().input_text();
    // `<attribute name="invisible" add="state == 'done'" separator="or"/>`
    if node.has_tag_name("attribute") {
        for attr in node
            .attributes()
            .filter(|attr| matches!(attr.name(), "add" | "remove") && spelled(attr))
        {
            mentions.extend(attribute_mentions(session, node, node, scope, attr.value(), |node| {
                XmlAstUtils::attr_value_offsets(&attr, node.document().input_text())
            }));
        }
        return mentions;
    }
    // a search view evaluates its expressions on the context, not on a record
    let in_search = scope.view_base().root.as_deref() == Some("search")
        || node.ancestors().any(|ancestor| ancestor.has_tag_name("search"));
    let tag = node.tag_name().name();
    for attr in node.attributes() {
        if !spelled(&attr) {
            continue;
        }
        let Some(offsets) = XmlAstUtils::attr_value_offsets(&attr, doc_text) else {
            continue;
        };
        let value = attr.value();
        match (tag, attr.name()) {
            ("xpath", "expr") => {
                let base = scope.view_base_at(node);
                mentions.extend(walk_xpath(session, value, Some(&offsets), &model, &base).mentions);
            }
            // `<a type="object" name="method">`
            ("a", "name") if is_of_type_object(node, scope) => {
                mentions.extend(name_mention(attr.value(), &offsets, &model, true));
            }
            // `<list action="method" type="object">`, and a spec that locates it
            // (`<list action="method" position=...>`)
            (tag, "action") if SUBVIEW_TAGS.contains(&tag) && is_of_type_object(node, scope) => {
                mentions.extend(name_mention(attr.value(), &offsets, &model, true));
            }
            // the record of a kanban card
            (_, name)
                if name.starts_with("t-")
                    && (node.ancestors().any(|ancestor| ancestor.has_tag_name("kanban"))
                        || scope.view_base_at(node).root.as_deref() == Some("kanban")) =>
            {
                record_mentions(value, &offsets, &model, &mut mentions);
            }
            // a field of the model that the field is grouped by, of the users of a calendar
            ("field", "groupby" | "avatar_field") => {
                if let Some(field) = node.attribute("name")
                    && let Some(comodel) = comodel_name(session, &model, field)
                {
                    items_mentions(value, &offsets, &comodel, &mut mentions);
                }
            }
            ("field", "write_field" | "filter_field") => {
                if let Some(written) = node.attribute("write_model") {
                    items_mentions(value, &offsets, &oyarn!("{}", written), &mut mentions);
                }
            }
            ("field", "options") => {
                // only the options that name fields are read
                let comodel = node
                    .attribute("name")
                    .filter(|_| value.contains("_field"))
                    .and_then(|field| comodel_name(session, &model, field));
                option_mentions(session, value, &offsets, &model, comodel.as_ref(), &mut mentions);
            }
            (tag, name) => {
                let on = On {
                    model: &model,
                    parent: scope.parent_model_name(session),
                    module: scope.module,
                    opens_action: node.attribute("type") == Some("action"),
                };
                expression_mentions(
                    session,
                    (tag, node.attribute("name")),
                    name,
                    in_search,
                    value,
                    &offsets,
                    &on,
                    &mut mentions,
                );
            }
        }
    }
    mentions
}

/// Whether `node`, else the element it locates in the base view, is of type object: it calls methods.
fn is_of_type_object(node: &Node, scope: &XmlScope) -> bool {
    match node.attribute("type") {
        Some(of) => of == "object",
        None => scope.view_base_at(node).located_attribute(node, "type").as_deref() == Some("object"),
    }
}

/// The name of the comodel of the field `field` of `model`.
fn comodel_name(session: &mut SessionInfo, model: &str, field: &str) -> Option<OYarn> {
    let comodel = XmlAstUtils::field_comodel(session, model, field)?;
    Some(session.model_mgr()[comodel].name().clone())
}

/// What an expression is evaluated on: the model of the record, and that of the record the list it is in belongs to
/// (`parent`).
struct On<'m> {
    model: &'m OYarn,
    parent: Option<OYarn>,
    /// The module of the file
    module: Option<ModuleKey>,
    /// The element is a button that opens an action (`type="action"`)
    opens_action: bool,
}

/// The model that receives the `context` of an element of a view (its tag and its `name`), if known: the one its keys
/// `default_<field>` are for. That of the context of an action is its `res_model` (`record_field_mentions`), that of the
/// context of a `<record>` its model (`data_mentions`).
fn context_model(session: &mut SessionInfo, tag: &str, name: Option<&str>, in_search: bool, on: &On) -> Option<OYarn> {
    match tag {
        // the records that the field leads to
        "field" if !in_search => comodel_name(session, on.model, name?),
        // what is created from the view: from the list that is searched, by the `<control>` of a list
        "field" | "filter" | "create" => Some(on.model.clone()),
        // the action it opens; what a method does with the context is not known
        "button" | "a" if on.opens_action => {
            let name = name?;
            let id = XmlAstUtils::format_xml_ids(name).into_iter().next()?;
            action_model(session, &name[id], on.module)
        }
        _ => None,
    }
}

/// The `res_model` of the action `xml_id`, named in a file of `module`.
fn action_model(session: &SessionInfo, xml_id: &str, module: Option<ModuleKey>) -> Option<OYarn> {
    let (module, id) = match xml_id.split_once('.') {
        Some((name, id)) => (session.sync_odoo.modules.get(name)?.upgrade(session.st())?, id),
        None => (module?, xml_id),
    };
    // a record that changes the action may not name the model
    ModuleSymbol::get_xml_id(session.st(), module, id)?
        .iter_valid(session.st())
        .find_map(|xml_id| match xml_id {
            XmlId::XmlRecord(record) => session.st()[record].get_field_text(XmlFieldName::ResModel, session.st()),
            _ => None,
        })
        .map(|model| oyarn!("{}", model.trim()))
}

/// The mentions of the expression `value` of the attribute `attr` of an element (its tag and its `name`).
#[allow(clippy::too_many_arguments)]
fn expression_mentions(
    session: &mut SessionInfo,
    (tag, name): (&str, Option<&str>),
    attr: &str,
    in_search: bool,
    value: &str,
    offsets: &[usize],
    on: &On,
    mentions: &mut Vec<FieldMention>,
) {
    match (tag, attr) {
        // not expressions: the name of a field, a list of them
        ("label", "for")
        | ("filter", "date")
        | ("progressbar", "field" | "sum_field")
        | (
            "calendar" | "gantt",
            "date_start"
            | "date_stop"
            | "date_delay"
            | "all_day"
            | "color"
            | "progress"
            | "create_name_field"
            | "dependency_field"
            | "dependency_inverted_field",
        )
        | ("list" | "tree" | "kanban" | "gantt" | "pivot" | "graph", "default_group_by" | "default_order")
        | ("kanban", "highlight_color")
        | ("hierarchy", "child_field" | "parent_field")
        | ("field", "filename")
        | ("groupby", "name") => {
            items_mentions(value, offsets, on.model, mentions);
            return;
        }
        _ => {}
    }
    let read = match (tag, attr) {
        (_, "invisible" | "readonly" | "required") => !in_search,
        ("field" | "filter", "domain") | ("field", "filter_domain") | ("field" | "button" | "filter" | "a" | "create", "context") => {
            true
        }
        // of the list, not of its records
        (_, "column_invisible") => true,
        ("list" | "tree" | "field" | "gantt", attr) if attr.starts_with("decoration-") => !in_search,
        _ => false,
    };
    if !read {
        return;
    }
    let Some(Parsed { expr, offsets, .. }) = parse(value, offsets) else {
        return;
    };
    match (tag, attr) {
        ("field", "domain") => {
            if let Some(comodel) = name.and_then(|field| comodel_name(session, on.model, field)) {
                leaf_mentions(&expr, &offsets, &comodel, mentions);
            }
            if !in_search {
                name_mentions(&expr, &offsets, on, mentions);
            }
        }
        (_, "domain" | "filter_domain") => leaf_mentions(&expr, &offsets, on.model, mentions),
        (_, "context") => {
            if tag == "filter" {
                group_by_mentions(&expr, &offsets, on.model, mentions);
            }
            if value.contains(DEFAULT_PREFIX)
                && let Some(model) = context_model(session, tag, name, in_search, on)
            {
                default_mentions(&expr, &offsets, &model, mentions);
            }
            if !in_search && !matches!(tag, "a" | "create") {
                name_mentions(&expr, &offsets, on, mentions);
            }
        }
        (_, "column_invisible") => parent_mentions(&expr, &offsets, on, mentions),
        _ => name_mentions(&expr, &offsets, on, mentions),
    }
}

/// The method or the field `value` is the name of.
fn name_mention(value: &str, offsets: &[usize], model: &OYarn, method: bool) -> Option<FieldMention> {
    let name = value.trim();
    let start = value.len() - value.trim_start().len();
    if !is_name(name) {
        return None;
    }
    let range = file_range(offsets, start..start + name.len())?;
    Some(FieldMention::single(model, name, range, method))
}

/// The fields that the options of a widget name (`options="{'currency_field': 'currency_id'}"`): of the record, or of
/// the comodel of the field of the widget.
fn option_mentions(
    session: &mut SessionInfo,
    value: &str,
    offsets: &[usize],
    model: &OYarn,
    comodel: Option<&OYarn>,
    mentions: &mut Vec<FieldMention>,
) {
    if !value.contains("_field") {
        return;
    }
    let Some(Parsed { expr, offsets, .. }) = parse(value, offsets) else {
        return;
    };
    let Expr::Dict(dict) = &expr else { return };
    for item in dict.items.iter() {
        let (Some(Expr::StringLiteral(key)), Expr::StringLiteral(field)) = (&item.key, &item.value) else {
            continue;
        };
        let key = key.value.to_str();
        if !key.ends_with("_field") {
            continue;
        }
        let of_comodel = comodel.filter(|comodel| {
            matches!(key, "color_field" | "fold_field" | "create_name_field")
                && !XmlAstUtils::resolve_member_on_model(session, comodel, field.value.to_str(), None, false).is_empty()
        });
        mentions.extend(path_mention(field, &offsets, of_comodel.unwrap_or(model), None));
    }
}

/// The fields of `record.name.value`, in the expressions of the templates of a kanban.
fn record_mentions(value: &str, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    let records = value
        .match_indices("record.")
        .chain(value.match_indices("record['"))
        .chain(value.match_indices("record[\""));
    for (index, record) in records {
        if value[..index].ends_with(|c: char| is_name_char(c) || c == '.') {
            continue;
        }
        let start = index + record.len();
        let name = value[start..]
            .split(|c: char| !is_name_char(c))
            .next()
            .unwrap_or_default();
        // a field has `value` and `raw_value`
        let read = &value[start + name.len()..];
        let read = match &record["record".len()..] {
            "['" => read.strip_prefix("']").unwrap_or_default(),
            "[\"" => read.strip_prefix("\"]").unwrap_or_default(),
            _ => read,
        };
        if !name.is_empty()
            && [".value", ".raw_value"].iter().any(|of| {
                read.strip_prefix(of)
                    .is_some_and(|rest| !rest.starts_with(is_name_char))
            })
            && let Some(range) = file_range(offsets, start..start + name.len())
        {
            mentions.push(FieldMention::single(model, name, range, false));
        }
    }
}

/// The field paths of a list of them (`default_order="date desc, partner_id.name"`, `for="name"`,
/// `default_group_by="date:month"`): the first word of each item.
fn items_mentions(value: &str, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    let mut start = 0;
    for item in value.split(',') {
        let blank = item.len() - item.trim_start().len();
        let path = item
            .trim_start()
            .split(|c: char| c.is_whitespace() || c == ':')
            .next()
            .unwrap_or_default();
        if let Some(segments) = path_segments(path, start + blank, offsets) {
            mentions.push(FieldMention {
                model: model.clone(),
                segments,
                method: false,
                lead: 0,
            });
        }
        start += item.len() + 1;
    }
}

/// The mentions of a text: the domain of an action, the new value of an attribute in a view that extends another.
pub fn text_mentions(
    session: &mut SessionInfo,
    node: &Node,
    scope: &XmlScope,
    name_hint: Option<&[String]>,
) -> Vec<FieldMention> {
    let Some(text) = node.text() else { return vec![] };
    if name_hint.is_some_and(|names| !names.iter().any(|name| text.contains(name.as_str()))) {
        return vec![];
    }
    let Some(parent) = node.parent_element() else {
        return vec![];
    };
    if scope.in_view_arch && parent.has_tag_name("attribute") {
        return attribute_mentions(session, node, &parent, scope, text, |node| {
            text_offsets(node.document().input_text(), node.range(), text)
        });
    }
    if !scope.in_view_arch
        && parent.has_tag_name("field")
        && let (Some(record_model), Some(field)) = (scope.record_model, scope.field_name)
    {
        let doc_text = node.document().input_text();
        if let Some(offsets) = text_offsets(doc_text, node.range(), text) {
            return record_field_mentions(session, &parent, record_model, field, text, &offsets, scope.module);
        }
    }
    vec![]
}

/// The mentions of the value of the `field` of a data record: the domain or the context of an action or a filter, the
/// domain of a rule.
fn record_field_mentions(
    session: &SessionInfo,
    node: &Node,
    record_model: &str,
    field: &str,
    value: &str,
    offsets: &[usize],
    module: Option<ModuleKey>,
) -> Vec<FieldMention> {
    let mut mentions = vec![];
    let sibling = |name: &str| {
        node.parent_element().and_then(|record| {
            record
                .children()
                .find(|child| child.has_tag_name("field") && child.attribute("name") == Some(name))
        })
    };
    let text_of = |name: &str| {
        sibling(name).and_then(|field| {
            field
                .text()
                .map(str::trim)
                .filter(|model| !model.is_empty())
                .map(|model| oyarn!("{}", model))
        })
    };
    let model = match (record_model, field) {
        ("ir.actions.act_window", "domain") => text_of("res_model"),
        // also in a record that changes an action
        ("ir.actions.act_window", "context") => text_of("res_model")
            .or_else(|| action_model(session, node.parent_element()?.attribute("id")?, module)),
        ("ir.filters", "domain" | "context" | "sort") => text_of("model_id"),
        // `<field name="model_id" ref="model_res_partner"/>`
        ("ir.rule", "domain_force") | ("ir.access", "domain") => sibling("model_id")
            .and_then(|field| field.attribute("ref"))
            .and_then(|id| session.model_mgr().model_of_xml_id(id)),
        _ => None,
    };
    if let Some(model) = model
        && let Some(Parsed { expr, offsets, .. }) = parse(value, offsets)
    {
        if field == "context" {
            group_by_mentions(&expr, &offsets, &model, &mut mentions);
            default_mentions(&expr, &offsets, &model, &mut mentions);
        } else if field == "sort" {
            // `["date desc", "name"]`
            let items = match &expr {
                Expr::List(list) => list.elts.as_slice(),
                _ => &[],
            };
            for item in items.iter().filter_map(Expr::as_string_literal_expr) {
                let len = item.value.to_str().split_whitespace().next().unwrap_or_default().len();
                mentions.extend(path_mention(item, &offsets, &model, Some(len)));
            }
        } else {
            leaf_mentions(&expr, &offsets, &model, &mut mentions);
        }
    }
    mentions
}

/// The mentions of the attributes of an element of a data file outside of the views: the method of a `<function>`, the
/// domain of a `search`, the value of a `<field eval>`.
pub fn data_mentions(
    session: &mut SessionInfo,
    node: &Node,
    scope: &XmlScope,
    name_hint: Option<&[String]>,
) -> Vec<FieldMention> {
    let mut mentions = vec![];
    if scope.in_view_arch || !node.is_element() {
        return mentions;
    }
    let doc_text = node.document().input_text();
    for attr in node.attributes() {
        if name_hint.is_some_and(|names| !names.iter().any(|name| attr.value().contains(name.as_str()))) {
            continue;
        }
        let Some(offsets) = XmlAstUtils::attr_value_offsets(&attr, doc_text) else {
            continue;
        };
        match (node.tag_name().name(), attr.name()) {
            ("function", "name") => {
                if let Some(model) = node.attribute("model") {
                    mentions.extend(name_mention(attr.value(), &offsets, &oyarn!("{}", model), true));
                }
            }
            // `<record model="x" context="{'default_y': 1}">`
            ("record", "context") => {
                if let Some(model) = node.attribute("model")
                    && let Some(Parsed { expr, offsets, .. }) = parse(attr.value(), &offsets)
                {
                    default_mentions(&expr, &offsets, &oyarn!("{}", model), &mut mentions);
                }
            }
            ("field" | "value" | "delete", "search") => {
                // of the model given, or of the comodel of the field
                let model = node
                    .attribute("model")
                    .map(|model| oyarn!("{}", model))
                    .or_else(|| comodel_name(session, scope.record_model?, node.attribute("name")?));
                if let Some(model) = model {
                    mentions.extend(domain_mentions(attr.value(), &offsets, &model, None));
                }
            }
            ("field", "eval") => {
                if let (Some(record_model), Some(field)) = (scope.record_model, node.attribute("name")) {
                    mentions.extend(record_field_mentions(
                        session,
                        node,
                        record_model,
                        field,
                        attr.value(),
                        &offsets,
                        scope.module,
                    ));
                    // `[(0, 0, {'name': 'x'})]`
                    if attr.value().contains('{')
                        && let Some(comodel) = comodel_name(session, record_model, field)
                    {
                        key_mentions(attr.value(), &offsets, &comodel, true, &mut mentions);
                    }
                }
                // `obj().search([('name', '=', 'x')])`
                if let Some(model) = node.attribute("model") {
                    obj_mentions(attr.value(), &offsets, &oyarn!("{}", model), &mut mentions);
                }
            }
            // the values of `<function name="write">`
            ("function" | "value", "eval") => {
                let function = node.ancestors().find(|ancestor| ancestor.has_tag_name("function"));
                if let Some(function) = function
                    && let Some(model) = function.attribute("model")
                    && matches!(function.attribute("name"), Some("write" | "create"))
                {
                    key_mentions(attr.value(), &offsets, &oyarn!("{}", model), false, &mut mentions);
                }
                // `<value model="x" eval="obj().search([('name', '=', 'x')]).ids"/>`, as of a field
                if node.has_tag_name("value")
                    && let Some(model) = node.attribute("model")
                {
                    obj_mentions(attr.value(), &offsets, &oyarn!("{}", model), &mut mentions);
                }
            }
            _ => {}
        }
    }
    mentions
}

/// The keys of the values of records of `model` in `value`: of commands (`[(0, 0, {'name': 'x'})]`), or of a dict,
/// alone or in a list.
fn key_mentions(value: &str, offsets: &[usize], model: &OYarn, commands: bool, mentions: &mut Vec<FieldMention>) {
    if !value.contains('{') {
        return;
    }
    let Some(Parsed { expr, offsets, .. }) = parse(value, offsets) else {
        return;
    };
    for (path, key) in values_keys(&expr, commands) {
        let mut segments = vec![];
        for name in path.into_iter().chain(std::iter::once(key)) {
            match path_mention(name, &offsets, model, None) {
                Some(mention) if mention.segments.len() == 1 => segments.extend(mention.segments),
                _ => {
                    segments.clear();
                    break;
                }
            }
        }
        if !segments.is_empty() {
            mentions.push(FieldMention {
                model: model.clone(),
                segments,
                method: false,
                lead: 0,
            });
        }
    }
}

/// The domains of the searches of `obj()`, the records of `model`.
fn obj_mentions(value: &str, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    /// `obj()`, and the records of the same model it gives (`obj().sudo()`, `obj().with_context(x=1)`)
    fn is_obj(expr: &Expr) -> bool {
        let Expr::Call(call) = expr else { return false };
        match call.func.as_ref() {
            Expr::Name(name) => name.id == "obj",
            Expr::Attribute(method) => {
                matches!(
                    method.attr.as_str(),
                    "sudo" | "with_context" | "with_company" | "with_user" | "with_env" | "with_prefetch"
                ) && is_obj(&method.value)
            }
            _ => false,
        }
    }
    struct Domains(Vec<Expr>);
    impl<'a> Visitor<'a> for Domains {
        fn visit_expr(&mut self, expr: &'a Expr) {
            if let Expr::Call(call) = expr
                && let Expr::Attribute(method) = call.func.as_ref()
                && matches!(method.attr.as_str(), "search" | "search_count" | "filtered_domain")
                && is_obj(&method.value)
                && let Some(domain) = call.arguments.args.first()
            {
                self.0.push(domain.clone());
            }
            visitor::walk_expr(self, expr);
        }
    }
    if !value.contains("obj(") {
        return;
    }
    let Some(Parsed { expr, offsets, .. }) = parse(value, offsets) else {
        return;
    };
    let mut domains = Domains(vec![]);
    domains.visit_expr(&expr);
    for domain in domains.0 {
        leaf_mentions(&domain, &offsets, model, mentions);
    }
}

/// The text of `<attribute name="invisible">`: the attribute of the element that is its parent (`<field name="x"
/// position="attributes">`) or that the parent selects (`<xpath>`), on the model of that element (`scope`).
fn attribute_mentions(
    session: &mut SessionInfo,
    node: &Node,
    attribute: &Node,
    scope: &XmlScope,
    text: &str,
    offsets: impl Fn(&Node) -> Option<Vec<usize>>,
) -> Vec<FieldMention> {
    let mut mentions = vec![];
    let (Some(attr), Some(target)) = (attribute.attribute("name"), attribute.parent_element()) else {
        return mentions;
    };
    if scope.view_target_model.is_none() && scope.inherited_view_model.is_none() {
        return mentions;
    }
    let Some(model) = scope.model_name(session) else {
        return mentions;
    };
    // a search view evaluates its expressions on the context, not on a record
    let base = scope.view_base_at(attribute);
    let Some(root) = base.root.as_deref() else {
        return mentions;
    };
    let element = if target.has_tag_name("xpath") {
        let Some(steps) = target.attribute("expr").and_then(xpath_steps) else {
            return mentions;
        };
        let Some((_, step)) = steps.last() else { return mentions };
        let (tag, predicates) = split_step(step);
        (tag.trim(), name_predicate(predicates, "name").map(|(name, _)| name))
    } else {
        (target.tag_name().name(), target.attribute("name"))
    };
    let on = On {
        model: &model,
        parent: scope.parent_model_name(session),
        module: scope.module,
        opens_action: target.attribute("type") == Some("action"),
    };
    // the method of the rows of a list or kanban of type object (`<attribute name="action">open</attribute>`)
    if attr == "action" && SUBVIEW_TAGS.contains(&element.0) {
        let given_type = target
            .children()
            .filter(|child| child.has_tag_name("attribute") && child.attribute("name") == Some("type"))
            .filter_map(|child| child.text())
            .next_back()
            .map(str::trim)
            .map(str::to_string);
        let base_type = match target.has_tag_name("xpath") {
            true => target
                .attribute("expr")
                .and_then(|expr| base.selected(expr))
                .and_then(|index| base.elements[index].attribute("type").map(str::to_string)),
            false => base.located_attribute(&target, "type"),
        };
        // the type the element has once all the specs of the extension are applied: also one a later spec sets
        let final_type = attribute.text().map(str::trim).and_then(|action| {
            scope.view_base_after(attribute).and_then(|after| {
                after
                    .elements
                    .iter()
                    .find(|element_of| element_of.tag == element.0 && element_of.attribute("action") == Some(action))
                    .and_then(|element_of| element_of.attribute("type").map(str::to_string))
            })
        });
        if final_type.or(given_type).or(base_type).as_deref() == Some("object") {
            mentions.extend(offsets(node).and_then(|offsets| name_mention(text, &offsets, &model, true)));
        }
        return mentions;
    }
    // another field or method
    if attr == "name" && matches!(element.0, "field" | "button" | "a") {
        mentions.extend(offsets(node).and_then(|offsets| name_mention(text, &offsets, &model, element.0 != "field")));
        return mentions;
    }
    if attr.starts_with("t-") && root == "kanban" {
        if let Some(offsets) = offsets(node) {
            record_mentions(text, &offsets, &model, &mut mentions);
        }
        return mentions;
    }
    if let Some(offsets) = offsets(node) {
        expression_mentions(
            session,
            element,
            attr,
            root == "search",
            text,
            &offsets,
            &on,
            &mut mentions,
        );
    }
    mentions
}

/// The symbols that the segment `last` of `mention` names, looked up on the model that the segments before it lead to.
pub fn resolve_mention(
    session: &mut SessionInfo,
    mention: &FieldMention,
    last: usize,
    from_module: Option<ModuleKey>,
) -> Vec<SymbolKey> {
    if mention.method {
        let (name, _) = &mention.segments[0];
        return XmlAstUtils::resolve_member_on_model(session, &mention.model, name, from_module, from_module.is_some())
            .into_iter()
            .filter(|symbol| symbol.typ() == SymType::FUNCTION)
            .collect();
    }
    let Some(segments) = mention.segments.get(..=last) else {
        return vec![];
    };
    let Some(model) = session.model_mgr().get_model_key(&mention.model) else {
        return vec![];
    };
    let Some(base) = session.model_mgr()[model].get_main_symbols(session, from_module).next() else {
        return vec![];
    };
    let mut walker = DeepFieldEvalWalker::new(base.into(), from_module);
    let mut fields = vec![];
    for (name, _) in segments {
        let Some(model_symbol) = walker.get_model_symbol(session) else {
            return vec![];
        };
        fields = walker.get_model_fields(session, model_symbol, name);
    }
    fields
}

/// An expression as it is read: between parentheses, so that it may start with blanks and span several lines, as the
/// web client and Odoo (which strips it) read it. The ranges of `expr` are in `value`, whose bytes are at `offsets`.
pub struct Parsed {
    pub expr: Expr,
    pub value: String,
    pub offsets: Vec<usize>,
}

pub fn parse(value: &str, offsets: &[usize]) -> Option<Parsed> {
    if value.trim().is_empty() || value.len() > crate::constants::MAX_XML_EXPRESSION_LEN {
        return None;
    }
    let wrapped = format!("({})", without_format_ids(value));
    let expr = ruff_python_parser::parse_expression(&wrapped).ok()?.into_expr();
    let mut wrapped_offsets = Vec::with_capacity(offsets.len() + 2);
    wrapped_offsets.extend(offsets.first());
    wrapped_offsets.extend(offsets);
    wrapped_offsets.extend(offsets.last());
    Some(Parsed {
        expr,
        value: wrapped,
        offsets: wrapped_offsets,
    })
}

/// `value` with a number of the same length for each `%(xml_id)d`, which Odoo replaces when it loads the file.
fn without_format_ids(value: &str) -> std::borrow::Cow<'_, str> {
    if !value.contains("%(") {
        return std::borrow::Cow::Borrowed(value);
    }
    let mut read = value.to_string();
    for range in XmlAstUtils::format_xml_ids(value) {
        // with `%(` before it and `)d` after it
        let (start, end) = (range.start - 2, range.end + 2);
        read.replace_range(start..end, &"1".repeat(end - start));
    }
    std::borrow::Cow::Owned(read)
}

/// The offset in the file of each byte of `decoded`, and of its end, from `raw`, what the file writes at `at`: an
/// entity or a character reference (`&gt;`, `&#39;`), read where `entities`, is one character of `decoded` and several
/// of the file; an end of line is read as `newline`, and where that is a space (an attribute value) so is a tab. `None`
/// when `raw` does not decode to `decoded`.
pub(crate) fn decoded_offsets(
    raw: &str,
    at: usize,
    decoded: &str,
    newline: char,
    entities: bool,
) -> Option<Vec<usize>> {
    let mut read = String::with_capacity(raw.len());
    let mut offsets = Vec::with_capacity(raw.len() + 1);
    let mut index = 0;
    while index < raw.len() {
        let rest = &raw[index..];
        let (character, raw_len) = if entities && let Some(entity) = rest.strip_prefix('&') {
            let end = entity.find(';')?;
            (referenced_character(&entity[..end])?, end + 2)
        } else if rest.starts_with("\r\n") {
            (newline, 2)
        } else {
            let character = rest.chars().next()?;
            let normalized = match character {
                '\r' | '\n' => newline,
                '\t' if newline == ' ' => ' ',
                _ => character,
            };
            (normalized, character.len_utf8())
        };
        offsets.extend(std::iter::repeat_n(at + index, character.len_utf8()));
        read.push(character);
        index += raw_len;
    }
    offsets.push(at + raw.len());
    (read == decoded).then_some(offsets)
}

/// The character of the reference `&name;`.
fn referenced_character(name: &str) -> Option<char> {
    Some(match name {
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
    })
}

/// The file offsets of the bytes of the decoded `text` of a text node whose raw range is `raw`, and of its end.
pub(crate) fn text_offsets(doc_text: &str, raw: Range<usize>, text: &str) -> Option<Vec<usize>> {
    let raw_text = doc_text.get(raw.clone())?;
    // what is in a CDATA section is written as is, but for the end of the lines
    match raw_text
        .strip_prefix("<![CDATA[")
        .and_then(|inner| inner.strip_suffix("]]>"))
    {
        Some(inner) => decoded_offsets(inner, raw.start + "<![CDATA[".len(), text, '\n', false),
        None => decoded_offsets(raw_text, raw.start, text, '\n', true),
    }
}

/// The file range of the bytes `range` of the decoded value.
fn file_range(offsets: &[usize], range: Range<usize>) -> Option<Range<usize>> {
    Some(*offsets.get(range.start)?..*offsets.get(range.end)?)
}

/// The mentions of a domain on `comodel` written in the text `value`, evaluated on a record of `model`.
pub fn domain_mentions(value: &str, offsets: &[usize], comodel: &OYarn, model: Option<&OYarn>) -> Vec<FieldMention> {
    let mut mentions = vec![];
    if let Some(Parsed { expr, offsets, .. }) = parse(value, offsets) {
        leaf_mentions(&expr, &offsets, comodel, &mut mentions);
        if let Some(model) = model {
            name_mentions(&expr, &offsets, &On { model, parent: None, module: None, opens_action: false }, &mut mentions);
        }
    }
    mentions
}

/// The fields of the parent record (`parent.state`).
fn parent_mentions(expr: &Expr, offsets: &[usize], on: &On, mentions: &mut Vec<FieldMention>) {
    struct Parents(Vec<(String, Range<usize>)>);
    impl<'a> Visitor<'a> for Parents {
        fn visit_expr(&mut self, expr: &'a Expr) {
            if let Expr::Attribute(attribute) = expr
                && matches!(attribute.value.as_ref(), Expr::Name(name) if name.id == "parent")
            {
                self.0
                    .push((attribute.attr.to_string(), attribute.attr.range.to_std_range()));
            }
            visitor::walk_expr(self, expr);
        }
    }
    let Some(parent) = on.parent.as_ref() else { return };
    let mut parents = Parents(vec![]);
    parents.visit_expr(expr);
    for (name, range) in parents.0 {
        if let Some(range) = file_range(offsets, range) {
            mentions.push(FieldMention::single(parent, name, range, false));
        }
    }
}

/// The free names of `expr` that can be fields of the record: not called (`len(x)`), not bound
/// in the expression (comprehension; a lambda is skipped), not a name of the evaluation context. And the fields of the
/// parent record.
fn name_mentions(expr: &Expr, offsets: &[usize], on: &On, mentions: &mut Vec<FieldMention>) {
    parent_mentions(expr, offsets, on, mentions);
    let model = on.model;
    #[derive(Default)]
    struct Names {
        free: Vec<(String, Range<usize>)>,
        bound: Vec<String>,
    }
    impl<'a> Visitor<'a> for Names {
        fn visit_expr(&mut self, expr: &'a Expr) {
            match expr {
                Expr::Name(name) if name.ctx == ExprContext::Load => {
                    self.free.push((name.id.to_string(), name.range.to_std_range()));
                }
                Expr::Name(name) => self.bound.push(name.id.to_string()),
                Expr::Call(call) => {
                    if !matches!(&*call.func, Expr::Name(_)) {
                        self.visit_expr(&call.func);
                    }
                    self.visit_arguments(&call.arguments);
                }
                // its parameters are not fields: not read at all
                Expr::Lambda(_) => {}
                _ => visitor::walk_expr(self, expr),
            }
        }
    }
    let mut names = Names::default();
    names.visit_expr(expr);
    for (name, range) in names.free {
        if names.bound.contains(&name) || CONTEXT_NAMES.contains(&name.as_str()) {
            continue;
        }
        if let Some(range) = file_range(offsets, range) {
            mentions.push(FieldMention::single(model, name, range, false));
        }
    }
}

/// The segments of the dotted `path` written at the byte `at` of a value whose bytes are at `offsets`, with their
/// ranges in the file. `None` when one of them is not a name.
fn path_segments(path: &str, mut at: usize, offsets: &[usize]) -> Option<Vec<(String, Range<usize>)>> {
    path.split('.')
        .map(|name| {
            let range = file_range(offsets, at..at + name.len()).filter(|_| is_name(name))?;
            at += name.len() + 1;
            Some((name.to_string(), range))
        })
        .collect()
}

/// The field path of the string `literal`, when it is written plainly, split into its segments. `path_len` limits it to
/// its first bytes (`total` of `total:sum`).
fn path_mention(
    literal: &ExprStringLiteral,
    offsets: &[usize],
    model: &OYarn,
    path_len: Option<usize>,
) -> Option<FieldMention> {
    let content = AstUtils::plain_content_range(literal)?;
    let text = literal.value.to_str();
    // `path_len` is that of the first word, which blanks may come before: it may end inside a character
    let path = text.get(..path_len.unwrap_or(text.len()).min(text.len()))?;
    Some(FieldMention {
        model: model.clone(),
        segments: path_segments(path, content.start, offsets)?,
        method: false,
        lead: 0,
    })
}

/// The paths of the leaves of a domain: the first item of each `(path, operator, value)`, also of the sub-domains of
/// `any`, on the model its field leads to.
fn leaf_mentions(expr: &Expr, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    'leaves: for (path, literal) in domain_leaves(expr) {
        let Some(mut mention) = path_mention(literal, offsets, model, None) else {
            continue;
        };
        // from the model of the domain, through the fields of `any`
        let mut segments = vec![];
        for field in path {
            // the model of the leaf is unknown without it
            let Some(through) = path_mention(field, offsets, model, None) else {
                continue 'leaves;
            };
            segments.extend(through.segments);
        }
        segments.append(&mut mention.segments);
        mention.segments = segments;
        mentions.push(mention);
    }
}

/// The `group_by` of the context of a search filter: a field (or a list of them), with an
/// optional granularity (`date:month`).
fn group_by_mentions(expr: &Expr, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    let Expr::Dict(dict) = expr else { return };
    for item in dict.items.iter() {
        if !matches!(&item.key, Some(Expr::StringLiteral(key)) if key.value.to_str() == "group_by") {
            continue;
        }
        let specs: Vec<&Expr> = match &item.value {
            Expr::List(list) => list.elts.iter().collect(),
            Expr::Tuple(tuple) => tuple.elts.iter().collect(),
            other => vec![other],
        };
        for spec in specs {
            if let Expr::StringLiteral(string) = spec {
                let path_len = string.value.to_str().find(':');
                mentions.extend(path_mention(string, offsets, model, path_len));
            }
        }
    }
}

/// The fields that a context gives a default to (`'default_name': 'x'`), on the model that receives it.
fn default_mentions(expr: &Expr, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    let Expr::Dict(dict) = expr else { return };
    for item in dict.items.iter() {
        if let Some(Expr::StringLiteral(key)) = &item.key
            && let Some(field) = default_field(key.value.to_str()).filter(|field| is_name(field))
            && let Some(start) = AstUtils::plain_content_range(key).map(|content| content.start + DEFAULT_PREFIX.len())
            && let Some(range) = file_range(offsets, start..start + field.len())
        {
            mentions.push(FieldMention {
                lead: DEFAULT_PREFIX.len(),
                ..FieldMention::single(model, field, range, false)
            });
        }
    }
}

/// The strings of `value` (a context) that are XML ids, the views of `'form_view_ref': 'module.view'`, with their range
/// in the file.
pub fn view_refs(value: &str, offsets: &[usize]) -> Vec<(String, Range<usize>)> {
    if !value.contains("_view_ref") {
        return vec![];
    }
    let Some(Parsed { expr, offsets, .. }) = parse(value, offsets) else {
        return vec![];
    };
    let Expr::Dict(dict) = &expr else { return vec![] };
    dict.items
        .iter()
        .filter_map(|item| {
            let (Some(Expr::StringLiteral(key)), Expr::StringLiteral(id)) = (&item.key, &item.value) else {
                return None;
            };
            if !key.value.to_str().ends_with("_view_ref") {
                return None;
            }
            let range = file_range(&offsets, AstUtils::plain_content_range(id)?)?;
            Some((id.value.to_str().to_string(), range))
        })
        .collect()
}

/// The strings of `value`, an expression of a template, that are XML ids: of `env.ref('module.id')` and of the groups
/// of `has_group('module.group')`, with their range in the file.
pub fn expression_xml_ids(value: &str, offsets: &[usize]) -> Vec<(String, Range<usize>)> {
    let Some(Parsed { expr, offsets, .. }) = parse(value, offsets) else {
        return vec![];
    };
    first_string_arguments(&expr, &["has_group", "has_groups", "user_has_groups", "ref"])
        .into_iter()
        .filter_map(|literal| {
            let id = literal.value.to_str();
            let listed = id
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | ',' | '!' | ' '));
            let range = AstUtils::plain_content_range(literal).filter(|_| listed)?;
            Some((id.to_string(), file_range(&offsets, range)?))
        })
        .collect()
}

/// The first argument, when it is a string, of the calls in `expr` of a function or a method named in `callees`.
pub fn first_string_arguments<'a>(expr: &'a Expr, callees: &[&str]) -> Vec<&'a ExprStringLiteral> {
    struct Calls<'a, 'c> {
        callees: &'c [&'c str],
        found: Vec<&'a ExprStringLiteral>,
    }
    impl<'a> Visitor<'a> for Calls<'a, '_> {
        fn visit_expr(&mut self, expr: &'a Expr) {
            if let Expr::Call(call) = expr
                && self.callees.contains(&AstUtils::callee_name(call))
                && let Some(Expr::StringLiteral(first)) = call.arguments.args.first()
            {
                self.found.push(first);
            }
            visitor::walk_expr(self, expr);
        }
    }
    let mut calls = Calls { callees, found: vec![] };
    calls.visit_expr(expr);
    calls.found
}

/// The values that the predicates of the xpath `value` compare `@t-call` and `@groups` with, XML ids or lists of them,
/// with their range in the file.
pub fn xpath_xml_ids(value: &str, offsets: &[usize]) -> Vec<(String, Range<usize>)> {
    let mut found = vec![];
    for attribute in ["@t-call", "@groups"] {
        for (index, _) in value.match_indices(attribute) {
            let rest = value[index + attribute.len()..].trim_start();
            let Some(rest) = rest.strip_prefix('=').map(str::trim_start) else {
                continue;
            };
            let Some(quote) = rest.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
                continue;
            };
            let start = value.len() - rest.len() + 1;
            let Some(end) = value[start..].find(quote).map(|length| start + length) else {
                continue;
            };
            if let Some(range) = file_range(offsets, start..end) {
                found.push((value[start..end].to_string(), range));
            }
        }
    }
    found
}

/// What the steps of an xpath are on.
pub struct XpathWalk {
    pub mentions: Vec<FieldMention>,
    /// The model of the element the xpath selects, on which what is put beside or inside it is too. `None`: not known.
    pub target_model: Option<OYarn>,
    /// The model of the record that the records of the subview of the element belong to.
    pub parent_model: Option<OYarn>,
    /// The comodel of the field the xpath selects, on which the subview put inside it is. `None`: no field is selected.
    pub subview_model: Option<Option<OYarn>>,
}

/// The steps of `value` split at the `/` outside its predicates and strings, each with the offset of its start.
/// `None` for what is not a plain path (a union).
fn xpath_steps(value: &str) -> Option<Vec<(usize, &str)>> {
    let (mut steps, mut depth, mut quote, mut start) = (vec![], 0usize, None, 0);
    for (index, c) in value.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '[') => depth += 1,
            (None, ']') => depth = depth.checked_sub(1)?,
            (None, '|') if depth == 0 => return None,
            (None, '/') if depth == 0 => {
                steps.push((start, &value[start..index]));
                start = index + 1;
            }
            _ => {}
        }
    }
    steps.push((start, &value[start..]));
    Some(steps.into_iter().filter(|(_, step)| !step.trim().is_empty()).collect())
}

/// The name the element must have in `attribute` (`name`) by `predicates` (`[@name='x']`,
/// `[@name='x' and not(@invisible)]`, `[@name='x'][1]`), with its range in them. `None` for another name or an
/// alternative (`or`).
fn name_predicate<'p>(predicates: &'p str, attribute: &str) -> Option<(&'p str, Range<usize>)> {
    let mut found = None;
    let mut quote = None;
    let mut depth = 0usize;
    for (index, c) in predicates.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '[' | '(') => depth += 1,
            (None, ']' | ')') => depth = depth.checked_sub(1)?,
            // an alternative
            (None, 'o')
                if predicates[index..].starts_with("or ") && predicates[..index].ends_with(char::is_whitespace) =>
            {
                return None;
            }
            (None, '@') if depth == 1 && found.is_none() => {
                let before = predicates[..index].trim_end();
                if !(before.ends_with('[') || before.ends_with(" and") || before.ends_with("]and")) {
                    continue;
                }
                let rest = predicates[index + 1..]
                    .strip_prefix(attribute)
                    .map(str::trim_start)
                    .and_then(|rest| rest.strip_prefix('='))
                    .map(str::trim_start);
                let Some(rest) = rest else { continue };
                let Some(q) = rest.chars().next().filter(|c| matches!(c, '\'' | '"')) else {
                    continue;
                };
                let Some(end) = rest[1..].find(q) else { continue };
                let name = &rest[1..1 + end];
                let start = predicates.len() - rest.len() + 1;
                // what follows the string may go on (`@name='a' or ...` is seen above, `concat`...)
                let after = rest[1 + end + 1..].trim_start();
                if (after.starts_with(']') || after.starts_with("and")) && is_name(name) {
                    found = Some((name, start..start + name.len()));
                }
            }
            _ => {}
        }
    }
    found
}

/// What the server knows of the view that a view extends.
#[derive(Default, Clone)]
pub struct ViewBase {
    /// its root element (`form`, `list`...)
    pub root: Option<String>,
    /// the elements of its arch, in the order of the document
    elements: Vec<BaseElement>,
}

#[derive(Clone)]
struct BaseElement {
    tag: String,
    attributes: Vec<(String, String)>,
    parent: Option<usize>,
    /// of how many fields it is in the subview
    depth: usize,
}

impl BaseElement {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(attribute, _)| attribute == name)
            .map(|(_, value)| value.as_str())
    }

    fn has_class(&self, class: &str) -> bool {
        self.attribute("class")
            .is_some_and(|classes| classes.split_whitespace().any(|of| of == class))
    }

    fn passes(&self, test: &XpathTest) -> bool {
        match test {
            XpathTest::Attribute(name) => self.attribute(name).is_some(),
            XpathTest::Equals(name, value) => self.attribute(name) == Some(value),
            XpathTest::Differs(name, value) => self.attribute(name).is_some_and(|of| of != value),
            XpathTest::Contains(name, value) => self.attribute(name).unwrap_or_default().contains(value.as_str()),
            XpathTest::HasClass(classes) => classes.iter().all(|class| self.has_class(class)),
            XpathTest::Not(test) => !self.passes(test),
            XpathTest::All(tests) => tests.iter().all(|test| self.passes(test)),
            XpathTest::Any(tests) => tests.iter().any(|test| self.passes(test)),
            XpathTest::Nth(_) | XpathTest::Last => true,
        }
    }
}

impl ViewBase {
    /// A view that extends none, of which nothing is selected.
    pub fn of_root(root: Option<String>) -> Self {
        Self {
            root,
            ..Self::default()
        }
    }

    /// The base view is `arch`, its `<field name="arch">`.
    pub fn of(root: Option<String>, arch: &Node) -> Self {
        let mut base = Self::of_root(root);
        base.add(arch, None, 0, &[]);
        base
    }

    /// The elements in `node`, under the element `parent` and in the subviews of `depth` fields. `replaced`: what `$0`
    /// means.
    fn add(&mut self, node: &Node, parent: Option<usize>, depth: usize, replaced: &[BaseElement]) {
        for child in node.children().filter(|child| child.is_element()) {
            self.add_element(&child, parent, depth, replaced);
        }
    }

    fn add_element(&mut self, node: &Node, parent: Option<usize>, depth: usize, replaced: &[BaseElement]) {
        let index = self.elements.len();
        let tag = node.tag_name().name().to_string();
        let attributes = node
            .attributes()
            .map(|attr| (attr.name().to_string(), attr.value().to_string()))
            .collect();
        let inner = depth + usize::from(Self::holds_subview(&tag));
        self.elements.push(BaseElement {
            tag,
            attributes,
            parent,
            depth,
        });
        if node.text() == Some("$0") {
            self.insert(index + 1..index + 1, replaced.to_vec(), Some(index), inner);
        }
        self.add(node, Some(index), inner, replaced);
    }

    fn holds_subview(tag: &str) -> bool {
        matches!(tag, "field" | "groupby")
    }

    /// The view with the spec `spec` of an extension applied.
    pub fn with_spec(&self, spec: &Node) -> Self {
        let mut extended = self.clone();
        extended.apply(spec);
        extended
    }

    /// The view with what the extension `arch` makes of it.
    pub fn extended(&self, arch: &Node) -> Self {
        let mut extended = self.clone();
        let mut specs: Vec<Node> = arch.children().filter(|child| child.is_element()).collect();
        if let [data] = specs.as_slice()
            && data.has_tag_name("data")
        {
            specs = data.children().filter(|child| child.is_element()).collect();
        }
        for spec in specs {
            extended.apply(&spec);
        }
        extended
    }

    fn apply(&mut self, spec: &Node) {
        let Some(mut target) = self.target(spec) else { return };
        let position = spec.attribute("position").unwrap_or("inside");
        if position == "attributes" {
            self.set_attributes(target, spec);
            return;
        }
        let replaced = self.subtree(target);
        let mut added = Self::default();
        for child in spec.children().filter(|child| child.is_element()) {
            if child.attribute("position") != Some("move") {
                added.add_element(&child, None, 0, &replaced);
            } else if let Some(moved) = self.target(&child)
                && !(moved..self.end(moved)).contains(&target)
            {
                let elements = self.subtree(moved);
                if moved < target {
                    target -= elements.len();
                }
                self.insert(moved..moved + elements.len(), vec![], None, 0);
                let at = added.elements.len();
                added.insert(at..at, elements, None, 0);
            }
        }
        let end = self.end(target);
        let BaseElement { parent, depth, .. } = self.elements[target];
        let inner = depth + usize::from(Self::holds_subview(&self.elements[target].tag));
        match position {
            "inside" => self.insert(end..end, added.elements, Some(target), inner),
            "replace" if spec.attribute("mode") == Some("inner") => {
                self.insert(target + 1..end, added.elements, Some(target), inner)
            }
            "replace" => self.insert(target..end, added.elements, parent, depth),
            "before" => self.insert(target..target, added.elements, parent, depth),
            "after" => self.insert(end..end, added.elements, parent, depth),
            _ => {}
        }
    }

    /// The element that `spec` (an `<xpath>`, or an element with a position) selects.
    fn target(&self, spec: &Node) -> Option<usize> {
        match spec.has_tag_name("xpath") {
            true => self.selected(spec.attribute("expr")?),
            false => self.located(spec),
        }
    }

    /// Where the elements in the one at `index` end.
    fn end(&self, index: usize) -> usize {
        let mut end = index + 1;
        while self
            .elements
            .get(end)
            .is_some_and(|element| element.parent.is_some_and(|parent| parent >= index))
        {
            end += 1;
        }
        end
    }

    /// The element at `index` with those in it, as a view of its own.
    fn subtree(&self, index: usize) -> Vec<BaseElement> {
        let depth = self.elements[index].depth;
        self.elements[index..self.end(index)]
            .iter()
            .map(|element| BaseElement {
                parent: element.parent.and_then(|parent| parent.checked_sub(index)),
                depth: element.depth - depth,
                ..element.clone()
            })
            .collect()
    }

    /// Put the elements `added`, of a view of their own, in place of those of `range`, under the element `parent`.
    fn insert(&mut self, range: Range<usize>, added: Vec<BaseElement>, parent: Option<usize>, depth: usize) {
        for element in &mut self.elements[range.end..] {
            element.parent = element.parent.map(|parent| {
                if parent >= range.end {
                    parent + added.len() - range.len()
                } else {
                    parent
                }
            });
        }
        let start = range.start;
        self.elements.splice(
            range,
            added.into_iter().map(|element| BaseElement {
                parent: element.parent.map_or(parent, |parent| Some(start + parent)),
                depth: element.depth + depth,
                ..element
            }),
        );
    }

    /// `<attribute name="x">value</attribute>`, `<attribute name="class" add="a" remove="b" separator=" "/>`.
    fn set_attributes(&mut self, target: usize, spec: &Node) {
        for child in spec.children().filter(|child| child.has_tag_name("attribute")) {
            let Some(name) = child.attribute("name") else { continue };
            let attributes = &mut self.elements[target].attributes;
            let value = match (child.attribute("add"), child.attribute("remove")) {
                (None, None) => child.text().unwrap_or_default().to_string(),
                (add, remove) => {
                    let separator = child.attribute("separator").unwrap_or(",");
                    // an expression, that no xpath reads
                    if matches!(separator.trim(), "and" | "or") {
                        continue;
                    }
                    let values = |of: &str| {
                        of.split(if separator.trim().is_empty() { " " } else { separator })
                            .map(|value| value.trim().to_string())
                            .filter(|value| !value.is_empty())
                            .collect::<Vec<_>>()
                    };
                    let removed = values(remove.unwrap_or_default());
                    let old = attributes
                        .iter()
                        .find(|(attribute, _)| attribute == name)
                        .map(|(_, value)| value.as_str());
                    let mut all = values(old.unwrap_or_default());
                    all.retain(|value| !removed.contains(value));
                    all.extend(values(add.unwrap_or_default()));
                    all.join(separator)
                }
            };
            attributes.retain(|(attribute, _)| attribute != name);
            if !value.is_empty() {
                attributes.push((name.to_string(), value));
            }
        }
    }

    /// The element that `node` (`<field name="x" position="after">`) selects: the first one with its tag and its
    /// attributes.
    fn located(&self, node: &Node) -> Option<usize> {
        // as Odoo locates it: a field by its name only, another element by all its attributes
        let compared = |name: &str| match node.tag_name().name() {
            "field" => name == "name",
            _ => !matches!(name, "position" | "version"),
        };
        self.elements.iter().position(|element| {
            element.tag == node.tag_name().name()
                && node
                    .attributes()
                    .filter(|attr| compared(attr.name()))
                    .all(|attr| element.attribute(attr.name()) == Some(attr.value()))
        })
    }

    /// The tag, among `views`, of the nearest view element around what the extension spec `spec` (an `<xpath>` or a
    /// located element, with its `position`) puts or changes: the view whose type the widgets there are of.
    pub fn view_tag_of_spec(&self, spec: &Node, views: &[&str]) -> Option<String> {
        let selected = if spec.has_tag_name("xpath") { self.selected(spec.attribute("expr")?) } else { self.located(spec) }?;
        // inside the element, or changing its attributes: the element is the first one that may be the view; beside
        // it: what holds it is
        let mut at = match spec.attribute("position").unwrap_or("inside") {
            "inside" | "attributes" => Some(selected),
            _ => self.elements[selected].parent,
        };
        while let Some(index) = at {
            let element = &self.elements[index];
            if views.contains(&element.tag.as_str()) {
                return Some(element.tag.clone());
            }
            at = element.parent;
        }
        None
    }

    /// The `attribute` of the element that `node` selects.
    fn located_attribute(&self, node: &Node, attribute: &str) -> Option<String> {
        if !node.has_attribute("position") {
            return None;
        }
        self.located(node)
            .and_then(|index| self.elements[index].attribute(attribute))
            .map(str::to_string)
    }

    /// The model of the element that `node` selects and that of its `parent`, when it is in a subview of a view of
    /// `model`.
    pub fn located_in_subview(
        &self,
        session: &mut SessionInfo,
        node: &Node,
        model: &OYarn,
    ) -> Option<(Option<OYarn>, Option<OYarn>)> {
        let index = self.located(node).filter(|index| self.elements[*index].depth > 0)?;
        Some(self.model_of(session, index, model))
    }

    /// The model of the element at `index` of a view of `model`, and that of the record that its subview belongs to.
    fn model_of(&self, session: &mut SessionInfo, index: usize, model: &OYarn) -> (Option<OYarn>, Option<OYarn>) {
        let mut fields = vec![];
        let mut above = self.elements[index].parent;
        while let Some(index) = above {
            let element = &self.elements[index];
            if Self::holds_subview(&element.tag) {
                fields.push(element.attribute("name"));
            }
            above = element.parent;
        }
        let (mut current, mut parent) = (Some(model.clone()), None);
        for field in fields.into_iter().rev() {
            let comodel = match (&current, field) {
                (Some(on), Some(field)) => comodel_name(session, on, field),
                _ => None,
            };
            parent = current.take().filter(|_| comodel.is_some());
            current = comodel;
        }
        (current, parent)
    }

    /// What each step of the xpath `value` selects, when it selects the element at `index`.
    fn elements_of_steps(&self, value: &str, steps: &[(usize, &str)], index: usize) -> Option<Vec<usize>> {
        let mut elements = vec![index];
        for position in (1..steps.len()).rev() {
            let mut above = self.elements[*elements.last()?].parent;
            let (tag, predicates) = split_step(steps[position - 1].1);
            let tests = xpath_predicates(predicates)?;
            let is_step = |element: &BaseElement| matches!(tag.trim(), "*") || element.tag == tag.trim();
            if value[..steps[position].0].trim_end().ends_with("//") {
                while let Some(index) = above
                    && !(is_step(&self.elements[index]) && tests.iter().all(|test| self.elements[index].passes(test)))
                {
                    above = self.elements[index].parent;
                }
            }
            elements.push(above?);
        }
        elements.reverse();
        Some(elements)
    }

    /// The first element that the xpath `value` selects. `None` when it selects none, or when it is none the server
    /// reads.
    fn selected(&self, value: &str) -> Option<usize> {
        let steps = xpath_steps(value)?;
        let mut current: Option<Vec<usize>> = None;
        for (start, step) in steps {
            let (tag, predicates) = split_step(step);
            let tag = tag.trim();
            if tag.is_empty()
                || !tag
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '*'))
                || tag.starts_with('.')
            {
                return None;
            }
            let tests = xpath_predicates(predicates)?;
            let before = value[..start].trim_end();
            let is_descendant = before.ends_with("//");
            let is_candidate = |index: usize| {
                let element = &self.elements[index];
                if tag != "*" && element.tag != tag {
                    return false;
                }
                match (&current, is_descendant) {
                    (None, true) => true,
                    // the root itself, or a child of it
                    (None, false) if before.ends_with('/') => element.parent.is_none(),
                    (None, false) => element
                        .parent
                        .is_some_and(|parent| self.elements[parent].parent.is_none()),
                    (Some(current), false) => element
                        .parent
                        .is_some_and(|parent| current.binary_search(&parent).is_ok()),
                    (Some(current), true) => {
                        let mut parent = element.parent;
                        while let Some(index) = parent {
                            if current.binary_search(&index).is_ok() {
                                return true;
                            }
                            parent = self.elements[index].parent;
                        }
                        false
                    }
                }
            };
            let mut found: Vec<usize> = (0..self.elements.len()).filter(|&index| is_candidate(index)).collect();
            for test in tests {
                match test {
                    // among those of its parent
                    XpathTest::Nth(nth) => {
                        let all = found.clone();
                        let of = |index: usize| {
                            all.iter()
                                .filter(|&&other| {
                                    other <= index && self.elements[other].parent == self.elements[index].parent
                                })
                                .count()
                        };
                        found.retain(|&index| of(index) == nth);
                    }
                    XpathTest::Last => {
                        let all = found.clone();
                        found.retain(|&index| {
                            !all.iter().any(|&other| {
                                other > index && self.elements[other].parent == self.elements[index].parent
                            })
                        });
                    }
                    test => found.retain(|&index| self.elements[index].passes(&test)),
                }
            }
            if found.is_empty() {
                return None;
            }
            current = Some(found);
        }
        current?.first().copied()
    }

    /// Whether the base view has elements for the step `tag[predicates]` of an xpath, in its subviews only.
    fn selects_in_subviews(&self, tag: &str, predicates: &str) -> bool {
        let class = predicates.split_once("hasclass(").and_then(|(_, rest)| {
            let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
            rest[1..].split_once(quote).map(|(class, _)| class)
        });
        let named: Vec<(&str, &str)> = ["name", "for", "t-name"]
            .into_iter()
            .filter_map(|attribute| name_predicate(predicates, attribute).map(|(name, _)| (attribute, name)))
            .collect();
        let mut depths = self
            .elements
            .iter()
            .filter(|element| {
                element.tag == tag
                    && class.is_none_or(|class| element.has_class(class))
                    && named
                        .iter()
                        .all(|(attribute, name)| element.attribute(attribute) == Some(name))
            })
            .map(|element| element.depth)
            .peekable();
        depths.peek().is_some() && depths.all(|depth| depth > 0)
    }
}

/// A predicate of an xpath.
enum XpathTest {
    Attribute(String),
    Equals(String, String),
    Differs(String, String),
    Contains(String, String),
    HasClass(Vec<String>),
    Not(Box<XpathTest>),
    All(Vec<XpathTest>),
    Any(Vec<XpathTest>),
    Nth(usize),
    Last,
}

/// The tests of `[a][b]`. `None` when one is not of those the server reads.
fn xpath_predicates(predicates: &str) -> Option<Vec<XpathTest>> {
    struct Reader<'t> {
        rest: &'t str,
    }
    impl<'t> Reader<'t> {
        fn takes(&mut self, token: &str) -> bool {
            match self.rest.trim_start().strip_prefix(token) {
                Some(rest) => {
                    self.rest = rest;
                    true
                }
                None => false,
            }
        }

        fn word(&mut self) -> Option<&'t str> {
            let rest = self.rest.trim_start();
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-')))
                .unwrap_or(rest.len());
            let (word, rest) = rest.split_at(end);
            self.rest = rest;
            (!word.is_empty()).then_some(word)
        }

        fn takes_word(&mut self, word: &str) -> bool {
            let before = self.rest;
            if self.word() == Some(word) {
                return true;
            }
            self.rest = before;
            false
        }

        fn string(&mut self) -> Option<String> {
            let rest = self.rest.trim_start();
            let quote = rest.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
            let (value, rest) = rest[1..].split_once(quote)?;
            self.rest = rest;
            Some(value.to_string())
        }

        fn any(&mut self) -> Option<XpathTest> {
            let mut tests = vec![self.all()?];
            while self.takes_word("or") {
                tests.push(self.all()?);
            }
            Some(if tests.len() == 1 {
                tests.remove(0)
            } else {
                XpathTest::Any(tests)
            })
        }

        fn all(&mut self) -> Option<XpathTest> {
            let mut tests = vec![self.test()?];
            while self.takes_word("and") {
                tests.push(self.test()?);
            }
            Some(if tests.len() == 1 {
                tests.remove(0)
            } else {
                XpathTest::All(tests)
            })
        }

        fn test(&mut self) -> Option<XpathTest> {
            if self.takes("(") {
                let test = self.any()?;
                return self.takes(")").then_some(test);
            }
            if self.takes("@") {
                let name = self.word()?.to_string();
                return Some(if self.takes("!=") {
                    XpathTest::Differs(name, self.string()?)
                } else if self.takes("=") {
                    XpathTest::Equals(name, self.string()?)
                } else {
                    XpathTest::Attribute(name)
                });
            }
            let word = self.word()?;
            if let Ok(nth) = word.parse() {
                return Some(XpathTest::Nth(nth));
            }
            if !self.takes("(") {
                return None;
            }
            let test = match word {
                "not" => XpathTest::Not(Box::new(self.any()?)),
                "last" => XpathTest::Last,
                "hasclass" => {
                    let mut classes = vec![self.string()?];
                    while self.takes(",") {
                        classes.push(self.string()?);
                    }
                    XpathTest::HasClass(classes)
                }
                "contains" => {
                    if !self.takes("@") {
                        return None;
                    }
                    let name = self.word()?.to_string();
                    if !self.takes(",") {
                        return None;
                    }
                    XpathTest::Contains(name, self.string()?)
                }
                _ => return None,
            };
            self.takes(")").then_some(test)
        }
    }
    let mut reader = Reader { rest: predicates };
    let mut tests = vec![];
    while reader.takes("[") {
        let test = reader.any()?;
        // a position is one only alone
        fn has_position(test: &XpathTest) -> bool {
            match test {
                XpathTest::Nth(_) | XpathTest::Last => true,
                XpathTest::Not(test) => has_position(test),
                XpathTest::All(tests) | XpathTest::Any(tests) => tests.iter().any(has_position),
                _ => false,
            }
        }
        if has_position(&test) && !matches!(test, XpathTest::Nth(_) | XpathTest::Last) || !reader.takes("]") {
            return None;
        }
        tests.push(test);
    }
    reader.rest.trim().is_empty().then_some(tests)
}

/// The steps of the xpath `value` of a view of `model`: a `field[@name='x']` or `button[@name='x']` (`a`) step names a
/// field or a method of the model the step is on. What is under a field is in its subview, on its comodel; a subview
/// element (`list`, `form`...) that follows no field is the view itself only as the first step, when it is the root of
/// the view (`root_tag`; of an extension whose base is not known, `form` only). Where the server cannot tell (a field
/// named no plain way, an axis, a predicate in a predicate, a subview of no known field), the model is unknown from
/// there on: nothing is named, rather than a field of another model. The same for the steps after a `*` that selects
/// nothing in the base view; the element such a `*` selects itself is left on the model of the step before it.
pub fn walk_xpath(
    session: &mut SessionInfo,
    value: &str,
    offsets: Option<&[usize]>,
    model: &OYarn,
    base: &ViewBase,
) -> XpathWalk {
    let mut walk = XpathWalk {
        mentions: vec![],
        target_model: None,
        parent_model: None,
        subview_model: None,
    };
    let Some(steps) = xpath_steps(value).filter(|steps| !steps.is_empty()) else {
        return walk;
    };
    let same_view = |a: &str, b: &str| a == b || (matches!(a, "list" | "tree") && matches!(b, "list" | "tree"));
    let mut current = Some(model.clone());
    let mut parent = None;
    let mut entered = false;
    // the comodel of the field of the step before: what its subview is on
    let mut subview: Option<Option<OYarn>> = None;
    // what each step selects in the base view
    let selected = base
        .selected(value)
        .and_then(|index| base.elements_of_steps(value, &steps, index));
    for (position, (start, step)) in steps.iter().enumerate() {
        let (tag, predicates) = split_step(step);
        let tag = tag.trim();
        let nested = predicates.matches('[').count() > 1
            && predicates
                .split("][")
                .any(|predicate| predicate.trim_start_matches('[').contains('['));
        if tag.contains("::") || tag.contains('(') || tag.starts_with('@') || tag == "." || tag == ".." || nested {
            return walk;
        }
        if let Some(comodel) = subview.take() {
            parent = current.take().filter(|_| comodel.is_some());
            current = comodel;
            entered = true;
        }
        let element = selected.as_ref().map(|elements| elements[position]);
        if let Some(element) = element {
            (current, parent) = base.model_of(session, element, model);
        } else if !entered && base.selects_in_subviews(tag, predicates) {
            // an element that another extension adds
            current = None;
        }
        let named = name_predicate(predicates, "name");
        let range = |name_range: &Range<usize>| {
            offsets.and_then(|offsets| {
                let at = start + (step.len() - predicates.len());
                file_range(offsets, at + name_range.start..at + name_range.end)
            })
        };
        match tag {
            "field" | "groupby" => match (named, current.clone()) {
                (Some((name, name_range)), Some(on)) => {
                    let known = !XmlAstUtils::resolve_member_on_model(session, &on, name, None, false).is_empty();
                    if known && let Some(range) = range(&name_range) {
                        walk.mentions.push(FieldMention::single(&on, name, range, false));
                    }
                    // of a subview: what it is on is not known
                    if !known {
                        current = None;
                    }
                    subview = Some(if known { comodel_name(session, &on, name) } else { None });
                }
                (None, Some(on)) => {
                    let name = element.and_then(|element| base.elements[element].attribute("name"));
                    subview = Some(name.and_then(|name| comodel_name(session, &on, name)));
                }
                _ => subview = Some(None),
            },
            // also `<a type="object">`
            "button" | "a" => {
                if let (Some((name, name_range)), Some(on)) = (named, current.clone()) {
                    let known = element.is_some()
                        || XmlAstUtils::resolve_member_on_model(session, &on, name, None, false)
                            .into_iter()
                            .any(|symbol| symbol.typ() == SymType::FUNCTION);
                    if !known {
                        // of a subview that another extension adds
                        current = None;
                    } else if let Some(range) = range(&name_range) {
                        walk.mentions.push(FieldMention::single(&on, name, range, true));
                    }
                }
            }
            // `//label[@for='field']`
            "label" => {
                if let (Some((name, name_range)), Some(on)) = (name_predicate(predicates, "for"), current.clone())
                    && let Some(range) = range(&name_range)
                {
                    walk.mentions.push(FieldMention::single(&on, name, range, false));
                }
            }
            "*" => subview = element.is_none().then_some(None),
            tag if SUBVIEW_TAGS.contains(&tag) => {
                // entered through its field above (`subview` taken), or the view itself
                let under_field = position > 0 && steps[position - 1].1.trim_start().starts_with("field");
                let is_root = position == 0
                    && match base.root.as_deref() {
                        Some(root) => same_view(root, tag),
                        None => tag == "form",
                    };
                if !under_field && !is_root && element.is_none() {
                    current = None;
                }
            }
            _ => {}
        }
    }
    walk.target_model = current;
    walk.parent_model = parent;
    walk.subview_model = subview;
    walk
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_name_predicate() {
        for (predicates, name) in [
            ("[@name='a']", Some("a")),
            ("[ @name = \"a\" ]", Some("a")),
            ("[@name='a' and @widget='b']", Some("a")),
            ("[@widget='b' and @name='a']", Some("a")),
            ("[@name='a'][1]", Some("a")),
            ("[1][@name='a']", Some("a")),
            ("[@name='a' and not(@name='b')]", Some("a")),
            ("[@name='a' or @name='b']", None),
            ("[not(@name='a')]", None),
            ("[@name!='a']", None),
            ("[@string='a']", None),
            ("[@name='a b']", None),
            ("[contains(@name, 'a')]", None),
            ("", None),
            ("[@string='for @name=x' and @name='a']", Some("a")),
            ("[@color='o' and @name='a']", Some("a")),
        ] {
            let found = name_predicate(predicates, "name");
            assert_eq!(found.as_ref().map(|(name, _)| *name), name, "{predicates}");
            if let Some((name, range)) = found {
                assert_eq!(&predicates[range], name);
            }
        }
    }

    #[test]
    fn the_offsets_of_a_text_with_references_and_ends_of_lines() {
        for (document, expected) in [
            ("<f>a&#39;b&#x26;</f>", vec![3, 4, 9, 10, 16]),
            ("<f>a\r\nb\rc</f>", vec![3, 4, 6, 7, 8, 9]),
            ("<f><![CDATA[a\r\nb\rc]]></f>", vec![12, 13, 15, 16, 17, 18]),
        ] {
            let parsed = roxmltree::Document::parse(document).unwrap();
            let node = parsed.root_element().first_child().unwrap();
            let offsets = text_offsets(document, node.range(), node.text().unwrap());
            assert_eq!(offsets, Some(expected), "{document:?}");
        }
    }

    #[test]
    fn a_leaf_under_an_any_that_cannot_be_read_names_nothing() {
        let named = |domain: &str| {
            let offsets: Vec<usize> = (0..=domain.len()).collect();
            let mut paths: Vec<String> = domain_mentions(domain, &offsets, &oyarn!("a.model"), None)
                .into_iter()
                .map(|mention| {
                    let names: Vec<String> = mention.segments.into_iter().map(|(name, _)| name).collect();
                    names.join(".")
                })
                .collect();
            paths.sort();
            paths
        };
        assert_eq!(
            named("[('line_ids', 'any', [('name', '=', 1)])]"),
            ["line_ids", "line_ids.name"]
        );
        assert_eq!(named("[('line_' 'ids', 'any', [('name', '=', 1)])]"), [""; 0]);
    }

    #[test]
    fn a_path_cut_inside_a_character_is_not_read() {
        // an item of `sort`, `" aé"`: its first word is 3 bytes long
        let Parsed { expr, offsets, .. } = parse("' aé'", &(0..=6).collect::<Vec<_>>()).unwrap();
        let literal = expr.as_string_literal_expr().unwrap();
        assert!(path_mention(literal, &offsets, &oyarn!("a.model"), Some(3)).is_none());
    }

    #[test]
    fn a_very_long_expression_is_not_read() {
        let read = |value: &str| parse(value, &(0..=value.len()).collect::<Vec<_>>()).is_some();
        assert!(read("active and (name)"));
        assert!(read(&format!("active{}", " ".repeat(1000))));
        // the parser would overflow the stack of this thread
        let deep = crate::constants::MAX_XML_EXPRESSION_LEN;
        assert!(!read(&format!("{}active{}", "(".repeat(deep), ")".repeat(deep))));
    }
}
