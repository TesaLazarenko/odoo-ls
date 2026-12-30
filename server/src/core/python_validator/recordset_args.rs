//! The names of fields that the methods of records are given as strings: `mapped("partner_id.name")`,
//! `filtered("active")`, `grouped("state")`, `read(["name"])`, `_read_group([], ["partner_id"], ["amount:sum"])`.
//! Odoo raises on a name that is no field.

use ruff_python_ast::{Expr, ExprStringLiteral};
use ruff_text_size::{Ranged, TextRange};

use crate::core::diagnostics::{Diag, DiagnosticCode, create_diag};
use crate::core::evaluation_utils::DeepFieldEvalWalker;
use crate::core::odoo::{is_field_of_some_model, may_be_added_field};
use crate::core::python_validator::record_values::{CallSite, guarded_field, is_checked_other_model, model_name_of};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey, SymbolKey};
use crate::features::ast_utils::AstUtils;
use crate::features::features_utils::RecordsetArg;
use crate::threads::SessionInfo;

/// `READ_GROUP_AGGREGATE` of all the versions, with what `_read_group_select` reads apart.
const AGGREGATES: &[&str] = &[
    "sum", "avg", "max", "min", "bool_and", "bool_or", "array_agg", "array_agg_distinct", "recordset", "count",
    "count_distinct", "sum_currency", "avg_currency",
];

/// Where the names are given, and the model they are of.
#[derive(Clone, Copy)]
pub(crate) struct FieldNames<'a> {
    pub model: ModelSymbolKey,
    pub from_module: Option<ModuleKey>,
    pub call: CallSite<'a>,
}

/// The diagnostics of `value`, given to the parameter `parameter` of `method`.
pub(crate) fn validate_recordset_arg(
    session: &mut SessionInfo,
    kind: RecordsetArg,
    method: &str,
    parameter: &str,
    names: FieldNames,
    value: &Expr,
) -> Vec<Diag> {
    let strings: Vec<&ExprStringLiteral> = match (kind, value) {
        (RecordsetArg::FieldPath, Expr::StringLiteral(path)) => vec![path],
        (RecordsetArg::FieldNames | RecordsetArg::GroupSpecs, Expr::List(list)) => strings_of(&list.elts),
        (RecordsetArg::FieldNames | RecordsetArg::GroupSpecs, Expr::Tuple(tuple)) => strings_of(&tuple.elts),
        (RecordsetArg::GroupSpecs, Expr::StringLiteral(spec)) if method == "read_group" => vec![spec],
        _ => return vec![],
    };
    // these take any name
    if matches!(method, "fields_get" | "default_get" | "modified") {
        return vec![];
    }
    let mut diagnostics = vec![];
    for string in strings {
        let text = string.value.to_str();
        match kind {
            RecordsetArg::GroupSpecs => diagnostics.extend(names.check_spec(session, string, parameter)),
            // the ORM takes one name there, not a path
            RecordsetArg::FieldNames if text.contains('.') => {}
            _ => diagnostics.extend(names.check_path(session, string, text.len())),
        }
    }
    diagnostics
}

/// Has `file` validated again when the members of `model` change.
pub(super) fn depend_on(session: &mut SessionInfo, file: Option<SourceFileKey>, model: Option<ModelSymbolKey>) {
    if let (Some(file), Some(model)) = (file, model)
        && session.st().in_workspace(file.into())
        && let Some(name) = model_name_of(session, model)
        && let Some(model) = session.model_mgr().get_model_key(&name)
    {
        session.model_mgr_mut()[model].add_dependent(file);
    }
}

fn strings_of(items: &[Expr]) -> Vec<&ExprStringLiteral> {
    items.iter().filter_map(Expr::as_string_literal_expr).collect()
}

impl FieldNames<'_> {
    /// The diagnostic of the first name of the path `string[..end]` that is no field.
    pub(crate) fn check_path(&self, session: &mut SessionInfo, string: &ExprStringLiteral, end: usize) -> Option<Diag> {
        let text = &string.value.to_str()[..end];
        if text.is_empty() {
            return None;
        }
        let mut walker = DeepFieldEvalWalker::new(self.model.into(), self.from_module);
        let mut start = 0;
        for (index, name) in text.split('.').enumerate() {
            // after a field that is no relation comes a property or a part of a date
            let model = walker.get_model_symbol(session)?;
            depend_on(session, self.call.file, model.as_model_symbol_key());
            if walker.get_model_fields(session, model, name).is_empty() {
                if self.may_be_field(session, model, name, index == 0, string.range()) {
                    return None;
                }
                let range = AstUtils::range_in_file(string, start, start + name.len()).unwrap_or(string.range());
                let fields = SymbolTable::all_fields(model, session, self.from_module);
                let fields: Vec<String> = fields.into_keys().map(|field| field.to_string()).collect();
                return create_diag(session, DiagnosticCode::OLS03014, &[], range)
                    .map(|diagnostic| diagnostic.with_suggestions(name, fields));
            }
            start += name.len() + 1;
        }
        None
    }

    /// Whether `name`, which `model` lacks, may be a field when the code runs.
    fn may_be_field(&self, session: &mut SessionInfo, model: SymbolKey, name: &str, is_first: bool, range: TextRange) -> bool {
        let position = range.start();
        may_be_added_field(session, model, name)
            || is_field_of_some_model(session, model, name)
            || (!is_first && is_checked_other_model(session, self.model, self.call, position))
            || model.as_model_symbol_key().is_none_or(|model| {
                let call = CallSite { receiver: self.call.receiver.filter(|_| is_first), ..self.call };
                guarded_field(session, model, self.from_module, call, None, name, position)
            })
    }

    /// The diagnostic of a column of a group method: `partner_id`, `date:month`, `amount:sum`, `__count`.
    fn check_spec(&self, session: &mut SessionInfo, string: &ExprStringLiteral, parameter: &str) -> Option<Diag> {
        let spec = string.value.to_str();
        // `alias:sum(field)` of `read_group`
        if spec.starts_with("__") || spec.contains('(') {
            return None;
        }
        let (path, function) = match spec.split_once(':') {
            Some((path, function)) => (path, Some(function)),
            None => (spec, None),
        };
        let missing = self.check_path(session, string, path.len());
        if missing.is_some() {
            return missing;
        }
        let function = function.filter(|function| parameter == "aggregates" && !AGGREGATES.contains(function))?;
        let range = AstUtils::range_in_file(string, path.len() + 1, spec.len()).unwrap_or(string.range());
        create_diag(session, DiagnosticCode::OLS03036, &[function], range)
            .map(|diagnostic| diagnostic.with_suggestions(function, AGGREGATES.iter().map(|name| name.to_string())))
    }
}
