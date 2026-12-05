use crate::core::diagnostics::{create_diag, Diag, DiagnosticCode};
use crate::core::symbols::SymbolTable;
use crate::core::symbols::symbol_keys::{ModelSymbolKey, ModuleKey, SourceFileKey};
use crate::core::python_validator::value_types::{check_field_value, Access};
use crate::features::features_utils::SpecialArg;
use crate::threads::SessionInfo;
use crate::constants::SymType;
use crate::core::model_names::{self, ModelNames};
use crate::core::python_arch_eval_hooks::get_base_model_symbol;
use crate::core::symbols::symbol_keys::SymbolKey;
use ruff_python_ast::Expr;
use ruff_text_size::{Ranged, TextSize};

/// Where a method of the ORM is called: its file, for the checks before the call, the scope its arguments are
/// evaluated in, and the records it is called on.
#[derive(Clone, Copy)]
pub(crate) struct CallSite<'a> {
    pub file: Option<SourceFileKey>,
    pub scope: Option<SymbolKey>,
    pub receiver: Option<&'a Expr>,
}

/// Validate the field *key/name* given to `create`, `write` or `update` called on `model`.
/// Each string key of a dict of values must be a field of the model, if the model is known, and
/// the field must take its value (`check_field_value`). A
/// field of a module outside the dependencies is not reported behind a runtime check of that
/// module (`test_guards`) before the call.
pub(crate) fn validate_record_values_arg(
    session: &mut SessionInfo<'_>,
    special_arg: SpecialArg,
    model: Option<ModelSymbolKey>,
    from_module: Option<ModuleKey>,
    method: &str,
    value: &Expr,
    call: CallSite,
) -> Vec<Diag> {
    let Some(model) = model else {
        return vec![];
    };
    let mut diagnostics = vec![];
    for dict in special_arg.values_dicts(value) {
        for item in dict.iter() {
            let Some(Expr::StringLiteral(field_name)) = item.key.as_ref() else {
                continue;
            };
            let is_empty = SymbolTable::get_member_symbol(
                session,
                model.into(),
                field_name.value.to_str(),
                from_module,
                false,
                true,
                false,
                false,
                false,
            )
            .0
            .is_empty();
            if is_empty
                && !taken_by_override(session, model, from_module, method, field_name.value.to_str())
                && !guarded_field(session, model, from_module, call, Some(method), field_name.value.to_str(), field_name.range().start())
                && !crate::core::odoo::is_manual_field(session, model.into(), field_name.value.to_str())
                && let Some(diagnostic) =
                    create_diag(session, DiagnosticCode::OLS03014, &[], field_name.range())
            {
                let fields: Vec<String> = SymbolTable::all_fields(model.into(), session, from_module).into_keys().map(|f| f.to_string()).collect();
                diagnostics.push(diagnostic.with_suggestions(field_name.value.to_str(), fields));
            } else if !is_empty && let Some(scope) = call.scope {
                diagnostics.extend(check_field_value(session, model, from_module, field_name.value.to_str(), &item.value, scope, item.value.start(), Access::of_method(method)));
            }
        }
    }
    diagnostics
}

/// Whether an override of `method` of `model` takes the key `key` out of the values itself (`account.payment.create`:
/// `vals.pop('write_off_line_vals')`), see `values_keys`. What `copy` and `copy_data` are given goes to `create`.
fn taken_by_override(session: &mut SessionInfo<'_>, model: ModelSymbolKey, from_module: Option<ModuleKey>, method: &str, key: &str) -> bool {
    let overridden: &[&str] = match method {
        "create" => &["create"],
        "write" => &["write"],
        "copy" => &["copy", "copy_data", "create"],
        "copy_data" => &["copy_data", "create"],
        "new" => &["new"],
        _ => return false,
    };
    let base_model = get_base_model_symbol(session.sync_odoo);
    for &overridden in overridden {
        let (definitions, _) = SymbolTable::get_member_symbol(session, model.into(), overridden, from_module, false, false, true, true, false);
        for definition in definitions {
            let Some(SymbolKey::Class(class)) = session.st().get_in_parents(definition, &[SymType::CLASS], true) else { continue };
            // the ORM itself reads the keys of its own data
            if base_model == Some(class.into()) {
                continue;
            }
            let Some(keys) = session.st()[class].values_keys.as_ref() else { continue };
            let read = match overridden {
                "create" => &keys.create,
                "write" => &keys.write,
                "new" => &keys.new,
                _ => &keys.copy,
            };
            if read.contains(key) || keys.lists.contains(key) {
                return true;
            }
        }
    }
    false
}

/// Where the code at `offset` is behind a check of the model of the records (`if records._name == 'other'`) that
/// excludes `model`: whether `name` may be a field of a model the check tells, or a key its `method` takes. `None`
/// when no check excludes `model`.
fn field_of_checked_model(session: &mut SessionInfo<'_>, model: &str, from_module: Option<ModuleKey>, call: CallSite, method: Option<&str>, name: &str, offset: TextSize) -> Option<bool> {
    let (file, receiver) = (call.file?, call.receiver?);
    let names = model_names::names_of(session, file, offset, receiver).filter(|names| names.excludes(model))?;
    let ModelNames::OneOf(names) = names else {
        return Some(true);
    };
    Some(names.is_empty() || names.iter().any(|checked| {
        let Some(key) = session.model_mgr().get_model_key(checked) else {
            return true;
        };
        session.model_mgr_mut()[key].add_dependent(file);
        let Some(symbol) = session.model_mgr()[key].get_main_symbols(session, None).next() else {
            return true;
        };
        !SymbolTable::get_member_symbol(session, symbol.into(), name, None, false, true, false, false, false).0.is_empty()
            || method.is_some_and(|method| taken_by_override(session, symbol, from_module, method, name))
            || crate::core::odoo::SyncOdoo::defer_to_unloaded(session, crate::core::odoo::Unloaded::Member { model: checked, name }, file, crate::constants::BuildSteps::ARCH_EVAL)
    }))
}

/// Whether the code at `offset` is behind a check that the records are not of `model`.
pub(crate) fn is_checked_other_model(session: &mut SessionInfo<'_>, model: ModelSymbolKey, call: CallSite, offset: TextSize) -> bool {
    let Some(name) = model.as_class_key().and_then(|class| session.st()[class]._model.as_ref().map(|m| m.name.clone())) else {
        return false;
    };
    let (Some(file), Some(receiver)) = (call.file, call.receiver) else {
        return false;
    };
    model_names::names_of(session, file, offset, receiver).is_some_and(|names| names.excludes(&name))
}

/// The field `name` of `model` comes from a module outside the dependencies of `from_module`, and
/// the code at `offset` only runs when that module is installed; or a module that is not
/// loaded may add it (`modules_scope = "dependencies"`): it is loaded and the file validated again,
/// so that the answer is that of `"all"`; or a check before the call tells that the records are of another model,
/// which has it.
pub(crate) fn guarded_field(
    session: &mut SessionInfo<'_>,
    model: ModelSymbolKey,
    from_module: Option<ModuleKey>,
    call: CallSite,
    method: Option<&str>,
    name: &str,
    offset: TextSize,
) -> bool {
    let model_name = model.as_class_key().and_then(|class| session.st()[class]._model.as_ref().map(|m| m.name.clone()));
    if let Some(model_name) = model_name.as_ref()
        && field_of_checked_model(session, model_name, from_module, call, method, name, offset) == Some(true)
    {
        return true;
    }
    let (Some(from_module), Some(file)) = (from_module, call.file) else {
        return false;
    };
    if let Some(model_name) = model_name
        && crate::core::odoo::SyncOdoo::defer_to_unloaded(session, crate::core::odoo::Unloaded::Member { model: &model_name, name }, file, crate::constants::BuildSteps::ARCH_EVAL)
    {
        return true;
    }
    let anywhere = SymbolTable::get_member_symbol(session, model.into(), name, None, false, true, false, true, false).0;
    let modules: Vec<String> = anywhere.iter()
        .filter_map(|symbol| session.st().find_module(*symbol))
        .map(|module| session.st()[module].dir_name.to_string())
        .collect();
    modules.iter().any(|module| crate::core::test_guards::is_guarded(session, file, from_module, offset, module, name, crate::core::test_guards::Failure::ValueError))
        // a field no module declares, behind a check of a module or a model the server knows nowhere (Enterprise)
        || (modules.is_empty() && crate::core::test_guards::is_guarded_by_unknown(session, file, from_module, offset, name, crate::core::test_guards::Failure::ValueError))
}
