//! The fields named in the expressions of the views and the actions: `xpath expr` steps
//! (`//field[@name='x']`), the modifiers (`invisible`, `readonly`, `required`), the domains (the
//! paths of their leaves on the comodel of a `<field>`, on the model of a `<filter>`, on the
//! `res_model` of an action) and the `context` of a field, a button or a filter (`group_by`).
//! What is not sure to be a field of a known model is skipped: definition and references may miss
//! one, never point at another.

use std::ops::Range;

use roxmltree::{Attribute, Node};
use ruff_python_ast::visitor::{self, Visitor};
use ruff_python_ast::{Expr, ExprContext};

use crate::constants::{OYarn, SymType};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::symbols::symbol_keys::{ModuleKey, SymbolKey};
use crate::features::xml_ast_utils::{XmlAstUtils, XmlScope, SUBVIEW_TAGS};
use crate::oyarn;
use crate::threads::SessionInfo;

/// A field path (or a method) named in an expression, with the model its first segment is on and
/// the range in the file of each segment.
pub struct FieldMention {
    pub model: OYarn,
    pub segments: Vec<(String, Range<usize>)>,
    /// `//button[@name='x']`: a method of the model, not a field
    pub method: bool,
}

/// The names of the evaluation context of the view modifiers and domains that are not fields.
const CONTEXT_NAMES: &[&str] = &[
    "context", "uid", "parent", "today", "now", "current_date", "time", "datetime", "relativedelta",
    "context_today", "current_company_id", "allowed_company_ids", "active_id", "active_ids", "active_model",
];

/// The mentions of the attributes of the element `node` of a view arch, in `scope` (that of the
/// children of its parent). With `name_hint`, only the attributes spelling it are read.
pub fn element_mentions(session: &mut SessionInfo, node: &Node, scope: &XmlScope, name_hint: Option<&[String]>) -> Vec<FieldMention> {
    let mut mentions = vec![];
    if !scope.in_view_arch || !node.is_element() {
        return mentions;
    }
    let spelled = |attr: &Attribute| name_hint.is_none_or(|names| names.iter().any(|name| attr.value().contains(name.as_str())));
    if !node.attributes().any(|attr| spelled(&attr)) {
        return mentions;
    }
    let Some(model) = scope.model_name(session) else { return mentions };
    let doc_text = node.document().input_text();
    // a search view evaluates its expressions on the context, not on a record
    let in_search = node.ancestors().any(|ancestor| ancestor.has_tag_name("search"));
    let tag = node.tag_name().name();
    for attr in node.attributes() {
        if !spelled(&attr) {
            continue;
        }
        let Some(offsets) = XmlAstUtils::attr_value_offsets(&attr, doc_text) else { continue };
        let value = attr.value();
        match (tag, attr.name()) {
            ("xpath", "expr") => {
                let root = XmlAstUtils::view_root_tag(session, node, scope.module);
                mentions.extend(walk_xpath(session, value, Some(&offsets), &model, root.as_deref()).mentions);
            },
            (tag, name) => expression_mentions(session, (tag, node.attribute("name")), name, in_search, value, &offsets, &model, &mut mentions),
        }
    }
    mentions
}

/// The mentions of the expression `value` of the attribute `attr` of an element (its tag and its `name`).
#[allow(clippy::too_many_arguments)]
fn expression_mentions(session: &mut SessionInfo, (tag, name): (&str, Option<&str>), attr: &str, in_search: bool, value: &str, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    let read = match (tag, attr) {
        (_, "invisible" | "readonly" | "required") => !in_search,
        ("field" | "filter", "domain") | ("field", "filter_domain") | ("field" | "button" | "filter", "context") => true,
        _ => false,
    };
    if !read {
        return;
    }
    let Some(Parsed { expr, value, offsets }) = parse(value, offsets) else { return };
    match (tag, attr) {
        ("field", "domain") => {
            let comodel = name.and_then(|field| XmlAstUtils::field_comodel(session, model, field))
                .map(|comodel| session.model_mgr()[comodel].name().clone());
            if let Some(comodel) = comodel {
                leaf_mentions(&expr, &value, &offsets, &comodel, mentions);
            }
            if !in_search {
                name_mentions(&expr, &offsets, model, mentions);
            }
        },
        (_, "domain" | "filter_domain") => leaf_mentions(&expr, &value, &offsets, model, mentions),
        (_, "context") => {
            if tag == "filter" {
                group_by_mentions(&expr, &value, &offsets, model, mentions);
            }
            if !in_search {
                name_mentions(&expr, &offsets, model, mentions);
            }
        },
        _ => name_mentions(&expr, &offsets, model, mentions),
    }
}

/// The mentions of a text: the domain of an action, the new value of an attribute in a view that extends another.
pub fn text_mentions(session: &mut SessionInfo, node: &Node, scope: &XmlScope, name_hint: Option<&[String]>) -> Vec<FieldMention> {
    let Some(text) = node.text() else { return vec![] };
    if name_hint.is_some_and(|names| !names.iter().any(|name| text.contains(name.as_str()))) {
        return vec![];
    }
    let Some(parent) = node.parent_element() else { return vec![] };
    if scope.in_view_arch && parent.has_tag_name("attribute") {
        return attribute_mentions(session, node, &parent, scope, text);
    }
    if scope.record_model == Some("ir.actions.act_window") && scope.field_name == Some("domain") {
        return action_domain_mentions(node, &parent, text);
    }
    vec![]
}

/// The text of `<field name="domain">` of an action (`ir.actions.act_window`): the paths of its leaves, on its
/// `res_model`.
fn action_domain_mentions(node: &Node, field: &Node, text: &str) -> Vec<FieldMention> {
    let mut mentions = vec![];
    let Some(res_model) = field.parent_element().and_then(|record| record.children()
        .find(|child| child.has_tag_name("field") && child.attribute("name") == Some("res_model"))
        .and_then(|child| child.text())
        .map(str::trim)
        .filter(|model| !model.is_empty())) else { return mentions };
    let Some(offsets) = text_offsets(node.document().input_text(), node.range(), text) else { return mentions };
    if let Some(Parsed { expr, value, offsets }) = parse(text, &offsets) {
        leaf_mentions(&expr, &value, &offsets, &oyarn!("{}", res_model), &mut mentions);
    }
    mentions
}

/// The text of `<attribute name="invisible">`: the attribute of the element that is its parent (`<field name="x"
/// position="attributes">`) or that the parent selects (`<xpath>`), on the model of that element (`scope`).
fn attribute_mentions(session: &mut SessionInfo, node: &Node, attribute: &Node, scope: &XmlScope, text: &str) -> Vec<FieldMention> {
    let mut mentions = vec![];
    let (Some(attr), Some(target)) = (attribute.attribute("name"), attribute.parent_element()) else { return mentions };
    if scope.view_target_model.is_none() {
        return mentions;
    }
    let Some(model) = scope.model_name(session) else { return mentions };
    // a search view evaluates its expressions on the context, not on a record
    let Some(root) = XmlAstUtils::view_root_tag(session, node, scope.module) else { return mentions };
    let element = if target.has_tag_name("xpath") {
        let Some(steps) = target.attribute("expr").and_then(xpath_steps) else { return mentions };
        let Some((_, step)) = steps.last() else { return mentions };
        let (tag, predicates) = step.split_at(step.find('[').unwrap_or(step.len()));
        (tag.trim(), name_predicate(predicates).map(|(name, _)| name))
    } else {
        (target.tag_name().name(), target.attribute("name"))
    };
    if let Some(offsets) = text_offsets(node.document().input_text(), node.range(), text) {
        expression_mentions(session, element, attr, root == "search", text, &offsets, &model, &mut mentions);
    }
    mentions
}

/// For the segments of `mention` up to `last` (included): the model each is looked up on and
/// the symbols it names.
pub fn resolve_mention(session: &mut SessionInfo, mention: &FieldMention, last: usize, from_module: Option<ModuleKey>) -> Vec<(OYarn, Vec<SymbolKey>)> {
    let mut resolved = vec![];
    if mention.method {
        let (name, _) = &mention.segments[0];
        let methods = XmlAstUtils::resolve_member_on_model(session, &mention.model, name, from_module, from_module.is_some())
            .into_iter().filter(|symbol| symbol.typ() == SymType::FUNCTION).collect();
        resolved.push((mention.model.clone(), methods));
        return resolved;
    }
    let Some(model) = session.model_mgr().get_model_key(&mention.model) else { return resolved };
    let Some(base) = session.model_mgr()[model].get_main_symbols(session, from_module).next() else { return resolved };
    let mut walker = DeepFieldEvalWalker::new(base.into(), from_module);
    for (name, _) in mention.segments.iter().take(last + 1) {
        let Some(model_symbol) = walker.get_model_symbol(session) else { break };
        let model_name = match model_symbol {
            SymbolKey::Class(class) => session.st()[class]._model.as_ref().map(|m| m.name.clone()),
            SymbolKey::XmlRecord(record) => session.st().get_declared_model(record).cloned(),
            _ => None,
        };
        let Some(model_name) = model_name else { break };
        let fields = walker.get_model_fields(session, model_symbol, name);
        resolved.push((model_name, fields));
    }
    resolved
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
    let wrapped = format!("({value})");
    let expr = ruff_python_parser::parse_expression(&wrapped).ok()?.into_expr();
    let mut wrapped_offsets = Vec::with_capacity(offsets.len() + 2);
    wrapped_offsets.extend(offsets.first());
    wrapped_offsets.extend(offsets);
    wrapped_offsets.extend(offsets.last());
    Some(Parsed { expr, value: wrapped, offsets: wrapped_offsets })
}

/// The file offsets of the bytes of the decoded `text` of a text node whose raw range is `raw`
/// (entities and `\r\n`), and of its end.
fn text_offsets(doc_text: &str, raw: Range<usize>, text: &str) -> Option<Vec<usize>> {
    let raw_text = doc_text.get(raw.clone())?;
    let mut decoded = String::with_capacity(raw_text.len());
    let mut offsets = Vec::with_capacity(raw_text.len() + 1);
    let mut index = 0;
    while index < raw_text.len() {
        let rest = &raw_text[index..];
        let (character, raw_len) = if let Some(entity) = rest.strip_prefix('&') {
            let end = entity.find(';')?;
            let character = match &entity[..end] {
                "lt" => '<',
                "gt" => '>',
                "amp" => '&',
                "quot" => '"',
                "apos" => '\'',
                _ => return None,
            };
            (character, end + 2)
        } else if rest.starts_with("\r\n") {
            ('\n', 2)
        } else {
            let character = rest.chars().next()?;
            (character, character.len_utf8())
        };
        for _ in 0..character.len_utf8() {
            offsets.push(raw.start + index);
        }
        decoded.push(character);
        index += raw_len;
    }
    offsets.push(raw.end);
    (decoded == text).then_some(offsets)
}

/// The file range of the bytes `range` of the decoded value.
fn file_range(offsets: &[usize], range: Range<usize>) -> Option<Range<usize>> {
    Some(*offsets.get(range.start)?..*offsets.get(range.end)?)
}

/// The free names of `expr` that can be fields of the record: not called (`len(x)`), not bound
/// in the expression (comprehension; a lambda is skipped), not a name of the evaluation context.
fn name_mentions(expr: &Expr, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    #[derive(Default)]
    struct Names {
        free: Vec<(String, Range<usize>)>,
        bound: Vec<String>,
    }
    impl<'a> Visitor<'a> for Names {
        fn visit_expr(&mut self, expr: &'a Expr) {
            match expr {
                Expr::Name(name) if name.ctx == ExprContext::Load => {
                    self.free.push((name.id.to_string(), name.range.start().to_usize()..name.range.end().to_usize()));
                },
                Expr::Name(name) => self.bound.push(name.id.to_string()),
                Expr::Call(call) => {
                    if !matches!(&*call.func, Expr::Name(_)) {
                        self.visit_expr(&call.func);
                    }
                    self.visit_arguments(&call.arguments);
                },
                // its parameters are not fields: not read at all
                Expr::Lambda(_) => {},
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
            mentions.push(FieldMention { model: model.clone(), segments: vec![(name, range)], method: false });
        }
    }
}

/// The field path of the string literal `literal` of `value`, when it is a plain one-part
/// string, split into its segments. `path_len` limits it to its first bytes (`total` of
/// `total:sum`).
fn path_mention(value: &str, literal: Range<usize>, offsets: &[usize], model: &OYarn, path_len: Option<usize>) -> Option<FieldMention> {
    let text = value.get(literal.clone())?;
    let bytes = text.as_bytes();
    if bytes.len() < 3 || !matches!(bytes[0], b'\'' | b'"') || bytes[bytes.len() - 1] != bytes[0] {
        return None;
    }
    let inner = &text[1..text.len() - 1];
    if inner.contains(['\\', '\'', '"']) {
        return None;
    }
    let path = &inner[..path_len.unwrap_or(inner.len()).min(inner.len())];
    let mut segments = vec![];
    let mut start = literal.start + 1;
    for name in path.split('.') {
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        segments.push((name.to_string(), file_range(offsets, start..start + name.len())?));
        start += name.len() + 1;
    }
    Some(FieldMention { model: model.clone(), segments, method: false })
}

/// The paths of the leaves of a domain: the first item of each `(path, operator, value)` of the
/// top list. The sub-domains of `any` are on another model and are skipped.
fn leaf_mentions(expr: &Expr, value: &str, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    let items = match expr {
        Expr::List(list) => &list.elts,
        Expr::Tuple(tuple) => &tuple.elts,
        _ => return,
    };
    for item in items {
        let leaf = match item {
            Expr::Tuple(tuple) => &tuple.elts,
            Expr::List(list) => &list.elts,
            _ => continue,
        };
        if leaf.len() == 3
            && let Expr::StringLiteral(path) = &leaf[0]
            && let Some(mention) = path_mention(value, path.range.start().to_usize()..path.range.end().to_usize(), offsets, model, None)
        {
            mentions.push(mention);
        }
    }
}

/// The `group_by` of the context of a search filter: a field (or a list of them), with an
/// optional granularity (`date:month`).
fn group_by_mentions(expr: &Expr, value: &str, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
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
                if let Some(mention) = path_mention(value, string.range.start().to_usize()..string.range.end().to_usize(), offsets, model, path_len) {
                    mentions.push(mention);
                }
            }
        }
    }
}

/// What the steps of an xpath are on.
pub struct XpathWalk {
    pub mentions: Vec<FieldMention>,
    /// The model of the element the xpath selects, on which what is put beside or inside it is too. `None`: not known.
    pub target_model: Option<OYarn>,
}

/// The steps of `value` split at the `/` outside its predicates and strings, each with the offset of its start.
/// `None` for what is not a plain path (a union).
fn xpath_steps(value: &str) -> Option<Vec<(usize, &str)>> {
    let (mut steps, mut depth, mut quote, mut start) = (vec![], 0usize, None, 0);
    for (index, c) in value.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {},
            (None, '\'' | '"') => quote = Some(c),
            (None, '[') => depth += 1,
            (None, ']') => depth = depth.checked_sub(1)?,
            (None, '|') if depth == 0 => return None,
            (None, '/') if depth == 0 => {
                steps.push((start, &value[start..index]));
                start = index + 1;
            },
            _ => {},
        }
    }
    steps.push((start, &value[start..]));
    Some(steps.into_iter().filter(|(_, step)| !step.trim().is_empty()).collect())
}

/// The name of the only predicate of `predicates` when it is `[@name='x']`, with its range in the predicates.
fn name_predicate(predicates: &str) -> Option<(&str, Range<usize>)> {
    let inner = predicates.strip_prefix("[@name=")?.strip_suffix(']')?;
    let quote = inner.chars().next().filter(|c| *c == '\'' || *c == '"')?;
    let name = inner[1..].strip_suffix(quote)?;
    (!name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| (name, "[@name=".len() + 1.."[@name=".len() + 1 + name.len()))
}

/// The steps of the xpath `value` of a view of `model`: a `field[@name='x']` or `button[@name='x']` step names a field
/// or a method of the model the step is on. What is under a field is in its subview, on its comodel; a subview element
/// (`list`, `form`...) that follows no field is the view itself only as the first step, when it is the root of the view
/// (`root_tag`; of an extension whose base is not known, `form` only). Where the server cannot tell (a field named no
/// plain way, `*`, an axis, a predicate in a predicate, a subview of no known field), the model is unknown from there
/// on: nothing is named, rather than a field of another model.
pub fn walk_xpath(session: &mut SessionInfo, value: &str, offsets: Option<&[usize]>, model: &OYarn, root_tag: Option<&str>) -> XpathWalk {
    let mut walk = XpathWalk { mentions: vec![], target_model: None };
    let Some(steps) = xpath_steps(value) else { return walk };
    let same_view = |a: &str, b: &str| a == b || (matches!(a, "list" | "tree") && matches!(b, "list" | "tree"));
    let mut current = Some(model.clone());
    // the comodel of the field of the step before: what its subview is on
    let mut subview: Option<Option<OYarn>> = None;
    for (position, (start, step)) in steps.iter().enumerate() {
        let (tag, predicates) = step.split_at(step.find('[').unwrap_or(step.len()));
        let tag = tag.trim();
        let nested = predicates.matches('[').count() > 1 && predicates.split("][").any(|predicate| predicate.trim_start_matches('[').contains('['));
        if tag.contains("::") || tag.contains('(') || tag.starts_with('@') || tag == "." || tag == ".." || nested {
            return walk;
        }
        if let Some(comodel) = subview.take() {
            current = comodel;
        }
        let named = name_predicate(predicates);
        let range = |name_range: &Range<usize>| offsets.and_then(|offsets| {
            let at = start + (step.len() - predicates.len());
            file_range(offsets, at + name_range.start..at + name_range.end)
        });
        match tag {
            "field" => match (named, current.clone()) {
                (Some((name, name_range)), Some(on)) => {
                    if let Some(range) = range(&name_range) {
                        walk.mentions.push(FieldMention { model: on.clone(), segments: vec![(name.to_string(), range)], method: false });
                    }
                    // of a subview: what it is on is not known
                    if XmlAstUtils::resolve_member_on_model(session, &on, name, None, false).is_empty() {
                        current = None;
                    }
                    subview = Some(XmlAstUtils::field_comodel(session, &on, name).map(|comodel| session.model_mgr()[comodel].name().clone()));
                },
                _ => subview = Some(None),
            },
            "button" => {
                if let (Some((name, name_range)), Some(on)) = (named, current.clone())
                    && let Some(range) = range(&name_range)
                {
                    walk.mentions.push(FieldMention { model: on, segments: vec![(name.to_string(), range)], method: true });
                }
            },
            "*" => subview = Some(None),
            tag if SUBVIEW_TAGS.contains(&tag) => {
                // entered through its field above (`subview` taken), or the view itself
                let under_field = position > 0 && steps[position - 1].1.trim_start().starts_with("field");
                let is_root = position == 0 && match root_tag {
                    Some(root) => same_view(root, tag),
                    None => tag == "form",
                };
                if !under_field && !is_root {
                    current = None;
                }
            },
            _ => {},
        }
    }
    walk.target_model = current;
    walk
}

#[cfg(test)]
mod tests {
    use super::*;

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
