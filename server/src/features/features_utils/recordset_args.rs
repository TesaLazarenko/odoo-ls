use ruff_python_ast::{Expr, ExprStringLiteral};
use ruff_text_size::TextRange;

use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SymbolKey, VariableKey};
use crate::threads::SessionInfo;

use super::field_paths;
use super::order;
use super::special_args::is_base_model_method;
use super::string_resolution::SegmentPick;

/// A string argument of a method of `BaseModel` naming fields of the model it is called on. Only
/// for navigation and completion: the validation does not check them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordsetArg {
    /// A field path: `mapped('line_ids.qty')`, `filtered('active')`, `grouped('partner_id')`
    FieldPath,
    /// An order: `sorted('name')` (a list with directions from 19.0)
    Order,
    /// The field specs of the group methods, a string or a list of them: `'total:sum'`,
    /// `'date:month'`, `'partner_id'`
    GroupSpecs,
}

impl RecordsetArg {
    /// The kind of the argument at `arg_index` (keyword arguments counted after the positional
    /// ones), given to `param` or by the keyword `keyword_name`, of a call to `callable_sym`.
    /// The methods are overloaded from 19.0, where the parameter is not known: the first
    /// positional argument is then the field path.
    pub fn classify(
        session: &SessionInfo,
        callable_sym: SymbolKey,
        param: Option<VariableKey>,
        arg_index: usize,
        keyword_name: Option<&str>,
    ) -> Option<Self> {
        let SymbolKey::Function(function) = callable_sym else {
            return None;
        };
        let method = session.st()[function].name.as_str();
        let name = match param {
            Some(param) => Some(session.st()[param].name.as_str()),
            None => keyword_name,
        };
        let first = |param_name: &str| name == Some(param_name) || (name.is_none() && arg_index == 0);
        let kind = match method {
            "mapped" | "filtered" if first("func") => RecordsetArg::FieldPath,
            "grouped" if first("key") => RecordsetArg::FieldPath,
            "sorted" if first("key") => RecordsetArg::Order,
            "read_group" | "_read_group" if matches!(name, Some("fields" | "groupby" | "aggregates")) => RecordsetArg::GroupSpecs,
            _ => return None,
        };
        is_base_model_method(session, callable_sym, &[method]).then_some(kind)
    }

    /// Whether `string` is the argument `value`, or an item of it for the group specs.
    pub fn is_in_value(self, value: &Expr, string: &ExprStringLiteral) -> bool {
        let is_string = |expr: &Expr| matches!(expr, Expr::StringLiteral(s) if s.range == string.range);
        match self {
            RecordsetArg::FieldPath | RecordsetArg::Order => is_string(value),
            RecordsetArg::GroupSpecs => match value {
                Expr::List(list) => list.elts.iter().any(is_string),
                Expr::Tuple(tuple) => tuple.elts.iter().any(is_string),
                _ => is_string(value),
            },
        }
    }

    /// The fields `string` names, on `model`, with the range of each.
    pub(super) fn find_fields(
        self,
        session: &mut SessionInfo,
        model: ModelSymbolKey,
        from_module: Option<ModuleKey>,
        string: &ExprStringLiteral,
        pick: SegmentPick,
    ) -> Vec<(SymbolKey, TextRange)> {
        match self {
            RecordsetArg::FieldPath => field_paths::find_nested_fields(session, model, from_module, string, pick),
            RecordsetArg::Order => order::find_order_fields(session, model, from_module, string, pick),
            RecordsetArg::GroupSpecs => {
                // `field`, `field:agg`, `field:granularity`, `field.path`; not `__count`, nor the
                // `alias:agg(field)` of the old `read_group`
                let spec = string.value.to_str();
                let path = spec.split(':').next().unwrap_or_default();
                if path.is_empty() || path.starts_with("__") || spec.contains('(') {
                    return vec![];
                }
                field_paths::find_nested_fields_in(session, model, from_module, string, path.len(), pick)
            }
        }
    }
}
