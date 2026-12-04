use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SymbolKey};
use ruff_python_ast::{Expr, ExprCall, ExprStringLiteral};
use ruff_text_size::{Ranged, TextRange, TextSize};

use crate::constants::OYarn;
use crate::features::ast_utils::AstUtils;
use crate::features::xml_expressions;
use crate::oyarn;
use crate::threads::SessionInfo;

use super::field_paths;
use super::model_members;
use super::special_args::domain_path;
use super::string_resolution::{SegmentPick, StringResolution, find_model_symbols};

/// Special type of parameter of a model field, indicating what kind of value it expects in odoo context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldParam {
    /// The model of a relational field, e.g. `comodel_name='res.partner'`
    Comodel,
    /// The field path the field is related to, e.g. `related='partner_id.name'`
    Related,
    /// A field path the field depends on, e.g. `depends=['partner_id.name']`
    Depends,
    /// The inverse field of a One2many on its comodel, e.g. `inverse_name='partner_id'`
    InverseField,
    /// A domain on the comodel of a relational field
    ComodelDomain,
    /// A field of the model, e.g. `currency_field='currency_id'`
    ModelField,
    /// A method of the model, e.g. `compute='_compute_name'`
    ModelMethod,
}

impl FieldParam {
    /// Whether `string` is in the correct expected position in the `value` expression.
    /// e.g. for `depends=['partner_id']`, the string `'partner_id'` is in the correct position.
    pub(super) fn is_in_value(self, value: &Expr, string: &ExprStringLiteral) -> bool {
        match self {
            FieldParam::Depends => match value {
                Expr::List(list) => list.elts.iter().any(|item| item.range() == string.range),
                Expr::Tuple(tuple) => tuple.elts.iter().any(|item| item.range() == string.range),
                _ => false,
            },
            // a domain, also written in a string
            FieldParam::ComodelDomain => domain_path(value, string).is_some()
                || matches!(value, Expr::StringLiteral(value_string) if value_string.range == string.range),
            // Otherwise the value is the string itself,
            // so the items of e.g. `selection=[('key', 'Label')]` are not matched
            _ => {
                matches!(value, Expr::StringLiteral(value_string) if value_string.range == string.range)
            }
        }
    }
}

/// The comodel given to a relational field class.
/// It is its first argument, or its `comodel_name` keyword argument.
/// e.g. `res.partner` in `fields.One2many('res.partner', 'parent_id')`
pub fn field_comodel_name(call_expr: &ExprCall) -> Option<&str> {
    match call_expr.arguments.args.first() {
        Some(Expr::StringLiteral(expr)) => Some(expr.value.to_str()),
        _ => call_expr
            .arguments
            .keywords
            .iter()
            .find(|kw| kw.arg.as_ref().is_some_and(|arg| arg.id == "comodel_name"))
            .and_then(|kw| match &kw.value {
                Expr::StringLiteral(expr) => Some(expr.value.to_str()),
                _ => None,
            }),
    }
}

/// The classes of the comodel given to a relational field class.
fn comodel_symbols(session: &mut SessionInfo, from_module: Option<ModuleKey>, call_expr: &ExprCall) -> Vec<ModelSymbolKey> {
    let Some(model_name) = field_comodel_name(call_expr) else {
        return vec![];
    };
    let Some(model) = session.model_mgr().get_model_key(model_name) else {
        return vec![];
    };
    session.model_mgr()[model].get_main_symbols(session, from_module).collect()
}

fn find_inverse_name_field_symbol(
    session: &mut SessionInfo,
    from_module: Option<ModuleKey>,
    field_value: &str,
    call_expr: &ExprCall,
) -> Vec<SymbolKey> {
    comodel_symbols(session, from_module, call_expr)
        .into_iter()
        .flat_map(|main_sym| {
            model_members::find_fields(session, main_sym, from_module, field_value)
        })
        .collect()
}

/// The fields named in `string`, a domain on `comodel` that the client evaluates on a record (`"[('x', '=', y)]"`).
fn find_fields_in_domain_string(
    session: &mut SessionInfo,
    scope: SymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    comodel: &OYarn,
    pick: SegmentPick,
) -> Vec<(SymbolKey, TextRange)> {
    let text = string.value.to_str();
    let Some(source) = session.st().get_file(scope)
        .and_then(|file| session.file_mgr().get_file_info(session.st().file_path(file)))
        .and_then(|info| session.file_mgr()[info].text_document().map(|document| document.contents().to_string())) else {
            return vec![];
        };
    let Some(offsets) = AstUtils::offsets_in_file(string, &source) else {
        return vec![];
    };
    let model = model_members::enclosing_model(session, scope).and_then(|model| match model {
        ModelSymbolKey::Class(class) => session.st()[class]._model.as_ref().map(|model| model.name.clone()),
        _ => None,
    });
    let mut found = vec![];
    for mention in xml_expressions::domain_mentions(text, &offsets, comodel, model.as_ref()) {
        for (index, (name, range)) in mention.segments.iter().enumerate() {
            // a name at the end of a literal of several ends there; one that is in two literals is none
            let range = range.start..range.start + name.len();
            if source.get(range.clone()) != Some(name.as_str()) {
                continue;
            }
            if matches!(pick, SegmentPick::Cursor(offset) if !(range.start..=range.end).contains(&offset)) {
                continue;
            }
            let range = TextRange::new(TextSize::new(range.start as u32), TextSize::new(range.end as u32));
            let resolved = xml_expressions::resolve_mention(session, &mention, index, from_module);
            if let Some((_, symbols)) = resolved.into_iter().nth(index) {
                found.extend(symbols.into_iter().map(|symbol| (symbol, range)));
            }
        }
    }
    found
}

/// Resolve `string` given to the field class parameter `field_param`, in its `value`.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_field_param(
    session: &mut SessionInfo,
    scope: SymbolKey,
    from_module: Option<ModuleKey>,
    string: &ExprStringLiteral,
    value: &Expr,
    call_expr: &ExprCall,
    field_param: FieldParam,
    pick: SegmentPick,
) -> Option<StringResolution> {
    let member_results = match field_param {
        FieldParam::Comodel => {
            let models = find_model_symbols(session, string.value.to_str(), from_module);
            // Models, not members, returned directly.
            return (!models.is_empty()).then_some(StringResolution::Model(models));
        }
        FieldParam::Related | FieldParam::Depends => {
            let model = model_members::enclosing_model(session, scope)?;
            field_paths::find_nested_fields(session, model, from_module, string, pick)
        }
        FieldParam::ComodelDomain if matches!(value, Expr::StringLiteral(_)) => {
            let comodel = field_comodel_name(call_expr).map(|name| oyarn!("{}", name))?;
            find_fields_in_domain_string(session, scope, from_module, string, &comodel, pick)
        }
        FieldParam::ComodelDomain => {
            let path = domain_path(value, string)?;
            let comodel = comodel_symbols(session, from_module, call_expr).into_iter().next()?;
            let model = field_paths::comodel_at(session, comodel, from_module, &path)?;
            field_paths::find_nested_fields(session, model, from_module, string, pick)
        }
        FieldParam::ModelField => {
            let model = model_members::enclosing_model(session, scope)?;
            model_members::find_fields(session, model, from_module, string.value.to_str())
                .into_iter()
                .map(|symbol| (symbol, string.range))
                .collect()
        }
        FieldParam::InverseField => {
            find_inverse_name_field_symbol(session, from_module, string.value.to_str(), call_expr)
                .into_iter()
                .map(|symbol| (symbol, string.range))
                .collect()
        }
        FieldParam::ModelMethod => {
            let model = model_members::enclosing_model(session, scope)?;
            model_members::find_methods(session, model, from_module, string.value.to_str())
                .into_iter()
                .map(|symbol| (symbol, string.range))
                .collect()
        }
    };
    StringResolution::from_members(member_results)
}
