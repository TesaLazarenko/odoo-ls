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
use crate::features::xml_ast_utils::{XmlAstUtils, XmlScope};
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
            ("xpath", "expr") => xpath_mentions(session, value, &offsets, &model, &mut mentions),
            (_, "invisible" | "readonly" | "required") if !in_search => {
                if let Some(expr) = parse(value) {
                    name_mentions(&expr, &offsets, &model, &mut mentions);
                }
            },
            ("field", "domain") => {
                let Some(expr) = parse(value) else { continue };
                let comodel = node.attribute("name")
                    .and_then(|field| XmlAstUtils::field_comodel(session, &model, field))
                    .map(|comodel| session.model_mgr()[comodel].name().clone());
                if let Some(comodel) = comodel {
                    leaf_mentions(&expr, value, &offsets, &comodel, &mut mentions);
                }
                if !in_search {
                    name_mentions(&expr, &offsets, &model, &mut mentions);
                }
            },
            ("filter", "domain") | ("field", "filter_domain") => {
                if let Some(expr) = parse(value) {
                    leaf_mentions(&expr, value, &offsets, &model, &mut mentions);
                }
            },
            ("field" | "button" | "filter", "context") => {
                let Some(expr) = parse(value) else { continue };
                if tag == "filter" {
                    group_by_mentions(&expr, value, &offsets, &model, &mut mentions);
                }
                if !in_search {
                    name_mentions(&expr, &offsets, &model, &mut mentions);
                }
            },
            _ => {},
        }
    }
    mentions
}

/// The mentions of the text of `<field name="domain">` of an action (`ir.actions.act_window`):
/// the paths of its leaves, on its `res_model`.
pub fn text_mentions(node: &Node, scope: &XmlScope, name_hint: Option<&[String]>) -> Vec<FieldMention> {
    let mut mentions = vec![];
    if scope.record_model != Some("ir.actions.act_window") || scope.field_name != Some("domain") {
        return mentions;
    }
    let (Some(text), Some(field)) = (node.text(), node.parent_element()) else { return mentions };
    if name_hint.is_some_and(|names| !names.iter().any(|name| text.contains(name.as_str()))) {
        return mentions;
    }
    let Some(res_model) = field.parent_element().and_then(|record| record.children()
        .find(|child| child.has_tag_name("field") && child.attribute("name") == Some("res_model"))
        .and_then(|child| child.text())
        .map(str::trim)
        .filter(|model| !model.is_empty())) else { return mentions };
    let raw = node.range();
    let Some(offsets) = text_offsets(node.document().input_text(), raw, text) else { return mentions };
    if let Some(expr) = parse(text) {
        leaf_mentions(&expr, text, &offsets, &oyarn!("{}", res_model), &mut mentions);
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

fn parse(value: &str) -> Option<Expr> {
    ruff_python_parser::parse_expression(value).ok().map(|parsed| parsed.into_expr())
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

/// The `field[@name='x']` and `button[@name='x']` steps of an xpath: the first on the model of
/// the view, a field after a field on its comodel (a subview). Anything less simple (an axis,
/// `..`) ends the resolution.
fn xpath_mentions(session: &mut SessionInfo, value: &str, offsets: &[usize], model: &OYarn, mentions: &mut Vec<FieldMention>) {
    let mut current = Some(model.clone());
    let mut index = 0;
    while let Some(found) = value[index..].find("[@name=") {
        let step_start = index + found;
        let after = step_start + "[@name=".len();
        let tag_start = value[..step_start].rfind(|c: char| !(c.is_alphanumeric() || c == '_')).map_or(0, |i| i + 1);
        let tag = &value[tag_start..step_start];
        let between = &value[index..tag_start];
        if between.contains("..") || between.contains("::") || between.contains('|') || between.contains(" or ") {
            return;
        }
        let Some(quote) = value[after..].chars().next().filter(|c| *c == '\'' || *c == '"') else { return };
        let Some(length) = value[after + 1..].find(quote) else { return };
        let name = &value[after + 1..after + 1 + length];
        index = after + 1 + length + 1;
        if !value[index..].starts_with(']') {
            return;
        }
        let is_field = tag == "field";
        if !(is_field || tag == "button") {
            continue;
        }
        let Some(model_name) = current.clone() else { return };
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return;
        }
        let Some(range) = file_range(offsets, after + 1..after + 1 + length) else { return };
        mentions.push(FieldMention { model: model_name.clone(), segments: vec![(name.to_string(), range)], method: !is_field });
        current = if is_field {
            XmlAstUtils::field_comodel(session, &model_name, name).map(|comodel| session.model_mgr()[comodel].name().clone())
        } else {
            None
        };
    }
}
