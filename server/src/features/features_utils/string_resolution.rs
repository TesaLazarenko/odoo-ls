use itertools::Itertools;
use ruff_python_ast::{Expr, ExprStringLiteral};
use ruff_text_size::{Ranged, TextRange, TextSize};
use crate::core::evaluation::{Evaluation, EvaluationSymbolPtr};
use crate::core::odoo::SyncOdoo;
use crate::core::symbols::storage::SymbolTable;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey, XmlId};
use crate::features::ast_utils::{AstUtils, StringContext};
use crate::features::references::ReferenceFeature;
use crate::threads::SessionInfo;

use super::{field_paths, model_members};
use super::call_args::resolve_call_argument;
use super::order::{find_order_fields, order_model_class};
use super::special_args::keys_in_commands;

/// What a model-related string literal resolves to. Shared by go-to-definition and
/// semantic tokens.
pub enum StringResolution {
    /// Field/method symbols with the sub-range each covers (dotted paths → one per segment)
    Members(Vec<(SymbolKey, TextRange)>),
    Model(Vec<ModelSymbolKey>),
    Module(ModuleKey),
    XmlId(Vec<XmlId>),
}

impl StringResolution {
    /// Construct a `StringResolution` from a list of member symbols.
    /// Returns `None` if the list is empty.
    pub(super) fn from_members(members: Vec<(SymbolKey, TextRange)>) -> Option<Self> {
        (!members.is_empty()).then_some(StringResolution::Members(members))
    }

    /// Merge the resolution of another callable for the same string.
    /// If the two resolutions are of different variants, keep the first one.
    pub(super) fn merge(self, other: Self) -> Self {
        match (self, other) {
            (StringResolution::Members(members), StringResolution::Members(others)) => {
                StringResolution::Members(members.into_iter().chain(others).unique().collect())
            }
            (StringResolution::Model(models), StringResolution::Model(others)) => {
                StringResolution::Model(models.into_iter().chain(others).unique().collect())
            }
            (resolution, _) => resolution,
        }
    }
}

/// Which dotted segments of a field path to return: the one under a byte offset
/// (definition/hover) or every segment (semantic tokens).
#[derive(Clone, Copy)]
pub enum SegmentPick {
    Cursor(usize),
    All,
}

/// Resolve a string using its syntactic context, e.g. a call argument.
/// Returns the fields/methods with the sub-range each covers, or a model.
pub(super) fn resolve_string_in_context(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    string: &ExprStringLiteral,
    string_ctx: &StringContext,
    pick: SegmentPick,
) -> Option<StringResolution> {
    let from_module = session.st().find_module(file_symbol);
    // Get the scope from an offset inside the string, after the opening quote
    let offset = string.range.start().to_usize() + 1;
    let scope = session.st().get_scope_symbol(file_symbol, offset as u32, false);
    match string_ctx {
        StringContext::CallArgument(call_expr) => {
            resolve_call_argument(session, scope, from_module, string, call_expr, pick)
        },
        StringContext::ModelField => {
            let model_class = order_model_class(session, scope)?;
            StringResolution::from_members(field_paths::find_nested_fields(session, model_class.into(), from_module, string, pick))
        }
        StringContext::SubscriptKey(subscript) => {
            let mut members = vec![];
            // `record['name']`, `record._fields['name']`
            let record = match subscript.value.as_ref() {
                Expr::Attribute(attribute) if attribute.attr.as_str() == "_fields" => &attribute.value,
                record => record,
            };
            for model in recordset_models(session, scope, record) {
                let fields = model_members::find_fields(session, model, from_module, string.value.to_str());
                members.extend(fields.into_iter().map(|symbol| (symbol, string.range)));
            }
            StringResolution::from_members(members.into_iter().unique().collect())
        }
        StringContext::Assigned(target, value) => {
            let mut path = vec![target.attr.as_str()];
            path.extend(keys_in_commands(value, string)?);
            let mut members = vec![];
            for model in recordset_models(session, scope, &target.value) {
                let Some(comodel) = field_paths::comodel_at(session, model, from_module, &path) else { continue };
                let fields = model_members::find_fields(session, comodel, from_module, string.value.to_str());
                members.extend(fields.into_iter().map(|symbol| (symbol, string.range)));
            }
            StringResolution::from_members(members.into_iter().unique().collect())
        }
        StringContext::ModelOrder => {
            let model_class = order_model_class(session, scope)?;
            StringResolution::from_members(find_order_fields(
                session,
                model_class.into(),
                from_module,
                string,
                pick,
            ))
        }
    }
}

/// The models of the records `expr` evaluates to.
pub(super) fn recordset_models(session: &mut SessionInfo, scope: SymbolKey, expr: &Expr) -> Vec<ModelSymbolKey> {
    let (evaluations, _) = Evaluation::eval_from_ast(session, expr, scope, &expr.range().start(), false, &mut vec![]);
    let mut models = vec![];
    for evaluation in evaluations {
        let symbol = evaluation.symbol.get_symbol(session, None, &mut vec![], None);
        for followed in SymbolTable::follow_ref(&symbol, session, None, false, false, None, None) {
            if matches!(&followed, EvaluationSymbolPtr::WEAK(weak) | EvaluationSymbolPtr::SELF(weak) if weak.is_instance() == Some(true))
                && let Some(SymbolKey::Class(class)) = followed.upgrade_weak(session.st())
                && session.st()[class]._model.is_some()
                && !models.contains(&ModelSymbolKey::Class(class)) {
                    models.push(ModelSymbolKey::Class(class));
                }
        }
    }
    models
}

/// The symbols of the model `name`, as seen from `from_module`.
pub(super) fn find_model_symbols(
    session: &SessionInfo,
    name: &str,
    from_module: Option<ModuleKey>,
) -> Vec<ModelSymbolKey> {
    let Some(model) = session.model_mgr().get_model_key(name) else {
        return vec![];
    };
    session.model_mgr()[model]
        .get_model_symbols(session.st(), from_module)
        .collect()
}

/// Resolve a model-related string to its symbols/category, in this order:
/// its context (field/method or model) → module → model → xml id.
/// `SegmentPick::All` returns every dotted segment (tokens) instead of just
/// the one under the cursor.
pub fn resolve_string_symbols(
    session: &mut SessionInfo,
    file_symbol: SourceFileKey,
    file_path: &str,
    string: &ExprStringLiteral,
    string_ctx: Option<&StringContext>,
    pick: SegmentPick,
) -> Option<StringResolution> {
    let from_module = session.st().find_module(file_symbol);
    let string_val = string.value.to_str();
    if let Some(string_ctx) = string_ctx {
        if let Some(resolution) = resolve_string_in_context(session, file_symbol, string, string_ctx, pick) {
            return Some(resolution);
        }
        // The `_order` of a model only holds fields, never a module, a model or an XML id.
        // Anywhere else, `_order` is a variable like any other.
        if matches!(string_ctx, StringContext::ModelOrder) {
            let scope = session.st().get_scope_symbol(
                file_symbol,
                string.range.start().to_u32() + 1,
                false,
            );
            if order_model_class(session, scope).is_some() {
                return None;
            }
        }
    }
    // the model of a converter of a route
    if let SegmentPick::Cursor(offset) = pick {
        for (model, start) in AstUtils::route_models(string_val) {
            if AstUtils::range_in_file(string, start, start + model.len()).is_some_and(|range| range.contains_inclusive(TextSize::new(offset as u32))) {
                let models = find_model_symbols(session, model, from_module);
                return (!models.is_empty()).then_some(StringResolution::Model(models));
            }
        }
    }
    if let SourceFileKey::Module(module_key) = file_symbol && file_path.ends_with("__manifest__.py") {
        let dir_alias = {
            let module_symbol = &session.st()[module_key];
            (module_symbol.module_name.as_str() == string_val).then(|| module_symbol.dir_name.clone())
        };
        // the function of the module that a hook names
        let is_hook = session.file_mgr().get_file_info(file_path)
            .and_then(|info| session.file_mgr()[info].file_info_ast.ast.as_py_ast().cloned())
            .is_some_and(|ast| ReferenceFeature::hooks_of_manifest(ast.get_stmts()).iter().any(|hook| hook.range == string.range));
        if is_hook {
            let functions = ReferenceFeature::functions_of_module(session, module_key, string_val);
            if !functions.is_empty() {
                return Some(StringResolution::Members(functions.into_iter().map(|function| (function, string.range)).collect()));
            }
        }
        let lookup = dir_alias.as_ref().map(|d| d.as_str()).unwrap_or(string_val);
        if let Some(module) = session.sync_odoo.modules.get(lookup).copied().and_then(|m| m.upgrade(session.st())) {
            return Some(StringResolution::Module(module));
        }
    }
    // the first argument of a function that takes no model
    let callee = match string_ctx {
        Some(StringContext::CallArgument(call)) if call.arguments.args.first().is_some_and(|first| first.range() == string.range) => AstUtils::callee_name(call),
        _ => "",
    };
    if !AstUtils::names_no_model(callee) {
        let model_syms = find_model_symbols(session, string_val, from_module);
        if !model_syms.is_empty() {
            return Some(StringResolution::Model(model_syms));
        }
    } else if !AstUtils::names_xml_id(callee) {
        return None;
    }
    // the group under the cursor of a list of them
    let group = match pick {
        SegmentPick::Cursor(offset) => AstUtils::groups_of(string_val).into_iter().find_map(|(group, start)| {
            AstUtils::range_in_file(string, start, start + group.len())
                .filter(|range| range.contains_inclusive(TextSize::new(offset as u32)))
                .map(|_| group)
        }),
        SegmentPick::All => None,
    };
    let xml_ids = SyncOdoo::get_xml_ids(session, file_symbol, group.unwrap_or(string_val), TextRange::default(), &mut vec![]);
    let xml_syms: Vec<_> = xml_ids.iter_valid(session.st()).collect();
    if !xml_syms.is_empty() {
        return Some(StringResolution::XmlId(xml_syms));
    }
    None
}
